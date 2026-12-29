use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use crate::datum::{self, Asked, Datum, Refusal};
use crate::gis::crs::{self, Placement};
use crate::lang::tr;
use crate::sources::form::{Direction, LineStart, Meaning, Measured, Measurement, Missing, Position, PropertySource, Row, StartAt, Zero};
use crate::sources::meaning;
use crate::things::kinds::{Kind, LineEnd, Quantity};
use crate::things::units::Unit;

const FITS: f64 = 0.8;
const RULED_OUT: f64 = 0.5;
const SAME_PLACE: f64 = 0.001;
const JOINTS: usize = 10;
const WINS: f64 = 0.75;
const LENGTHS: [&str; 5] = ["m", "cm", "mm", "km", "ft"];
const ANGLES: [&str; 3] = ["deg", "gon", "rad"];
const SYMMETRY_DEG: f64 = 180.0;

pub struct Repeated {
    pub holds: bool,
    pub why: String,
}

fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

struct Fit {
    share: f64,
    median: f64,
    resolution: f64,
    alike: Option<&'static str>,
}

struct Compared {
    rows: Vec<Row>,
    from: Option<Datum>,
}

fn compared(m: &Measurement, claimed_datum: Option<&str>) -> Result<Compared, String> {
    let written = |d: Option<&str>| d.and_then(Datum::written);
    let (theirs, ours) = match (written(m.against.datum.as_deref()), written(claimed_datum)) {
        (Some(theirs), Some(ours)) if theirs != ours => (theirs, ours),
        _ => return Ok(Compared { rows: m.rows.clone(), from: None }),
    };
    let differ = |why: String| format!("{} {}, {} {}; {why}", tr("vergeleken met", "compared with"), theirs.name(), tr("de bewering zegt", "the claim says"), ours.name());
    if !datum::conversions(theirs).contains(&ours) {
        return Err(differ(Refusal::Unpublished.says()));
    }
    let transformer = crs::Transformer::new(&m.sample.crs, "EPSG:4326")?;
    let asked = Asked::now();
    let converted = |row: &Row| {
        let at = row.at.ok_or_else(|| differ(tr("geef elke rij at: [x, y] in het stelsel van sample, dan rekent de controle om", "give every row at: [x, y] in the CRS of sample, and the check converts").into()))?;
        let shift = datum::shift(theirs, ours, Some(transformer.apply(at)?), asked).map_err(|why| differ(why.says()))?;
        if let Some(why) = shift.better {
            return Err(differ(why.says()));
        }
        Ok::<_, String>(Row { reference: row.reference + shift.metres, ..row.clone() })
    };
    Ok(Compared { rows: m.rows.iter().map(converted).collect::<Result<_, _>>()?, from: Some(theirs) })
}

fn fit_missing(m: &Measurement, factor: f64, claimed_datum: Option<&str>, missing: &dyn Fn(f64) -> bool) -> Result<Fit, String> {
    let compared = compared(m, claimed_datum)?;
    let [lo, hi] = m.expect.ok_or_else(|| tr("expect ontbreekt", "expect is missing").to_owned())?;
    let (absent, present): (Vec<_>, Vec<_>) = compared.rows.iter().partition(|r| missing(r.value));
    for (rows, which) in [(&absent, tr("met een ontbrekende waarde", "with a missing value")), (&present, tr("met een andere waarde", "with another value"))] {
        if rows.len() < 20 {
            return Err(format!("{} {} {which}; {}", rows.len(), tr("rijen", "rows"), tr("minstens 20 van elk", "at least 20 of each")));
        }
    }
    let share = |rows: &[&Row]| rows.iter().filter(|r| (lo..=hi).contains(&(r.reference - r.value * factor))).count() as f64 / rows.len() as f64;
    let (levels, sentinels) = (share(&present), share(&absent));
    if levels < FITS {
        return Err(format!("{} {} {} [{lo}, {hi}]: {}", tr("maar", "only"), percent(levels), tr("van de andere waarden valt binnen", "of the other values fall within"), tr("de vergelijking zegt niets", "the comparison proves nothing")));
    }
    let mut markers: BTreeMap<u64, Vec<&Row>> = BTreeMap::new();
    for row in &absent {
        markers.entry(row.value.to_bits()).or_default().push(row);
    }
    let enough_alone = markers.into_values().filter(|rows| rows.len() >= 20);
    for rows in std::iter::once(absent.clone()).chain(enough_alone) {
        if share(&rows) > levels * RULED_OUT {
            let values = if rows.len() == absent.len() { String::new() } else { format!(" {}", rows[0].value) };
            return Err(format!("{}{values} {} {} {}: {}", tr("de ontbrekende waarde", "the missing value"), tr("past ook bij", "fits too, for"), percent(share(&rows)), tr("van haar rijen", "of its rows"), tr("ze kan een echte waarde zijn", "it may be a real value")));
        }
    }
    let mut off: Vec<f64> = absent.iter().map(|r| r.reference - r.value * factor).collect();
    off.sort_by(f64::total_cmp);
    Ok(Fit { share: 1.0 - sentinels, median: off[off.len() / 2], resolution: 0.0, alike: None })
}

fn fit_rows(m: &Measurement, factor: f64, claimed_datum: Option<&str>, stated_accuracy: Option<f64>) -> Result<Fit, String> {
    let compared = compared(m, claimed_datum)?;
    if compared.rows.len() < 20 {
        return Err(format!("{} {}; {}", compared.rows.len(), tr("rijen", "rows"), tr("minstens 20 om iets uit te sluiten", "at least 20 to rule anything out")));
    }
    let [lo, hi] = m.expect.ok_or_else(|| tr("expect ontbreekt", "expect is missing").to_owned())?;
    let share = |factor: f64, shift: f64| compared.rows.iter().filter(|r| (lo..=hi).contains(&(r.reference - (r.value * factor + shift)))).count() as f64 / compared.rows.len() as f64;
    let claimed = share(factor, 0.0);
    if claimed < FITS {
        return Err(format!("{} {} {} [{lo}, {hi}]", tr("maar", "only"), percent(claimed), tr("van de rijen valt binnen", "of the rows fall within")));
    }
    let farthest = m.rows.iter().map(|r| r.value.abs()).fold(0.0, f64::max);
    let makes_a_difference = |unit: &Unit| {
        let apart = (unit.to_si() - factor).abs();
        apart > 1e-12 && stated_accuracy.is_none_or(|accuracy| farthest * apart >= accuracy)
    };
    for unit in LENGTHS.into_iter().map(Unit::of).filter(makes_a_difference) {
        let other = share(unit.to_si(), 0.0);
        if other > claimed * RULED_OUT {
            return Err(format!("{} {} {} ({} {})", tr("de eenheid", "the unit"), unit, tr("past ook", "fits too"), percent(other), tr("van de rijen", "of the rows")));
        }
    }
    if let Some(theirs) = compared.from {
        let other = m.rows.iter().filter(|r| (lo..=hi).contains(&(r.reference - r.value * factor))).count() as f64 / m.rows.len() as f64;
        if other > claimed * RULED_OUT {
            return Err(format!("{} {} ({} {})", theirs.name(), tr("past ook", "fits too"), percent(other), tr("van de rijen", "of the rows")));
        }
    }
    for alternative in &m.alternatives {
        let other = share(factor, alternative.offset).max(share(factor, -alternative.offset));
        if other > claimed * RULED_OUT {
            return Err(format!("{} ({} {} m) {} ({})", alternative.name, tr("verschoven", "shifted"), alternative.offset, tr("past ook", "fits too"), percent(other)));
        }
    }
    let resolution = (1..=10_000).map(|i| i as f64 * 0.01).find(|d| share(factor, *d) <= claimed * RULED_OUT && share(factor, -d) <= claimed * RULED_OUT).unwrap_or(f64::INFINITY);
    let mut differences: Vec<f64> = compared.rows.iter().map(|r| r.reference - r.value * factor).collect();
    differences.sort_by(f64::total_cmp);
    Ok(Fit { share: claimed, median: differences[differences.len() / 2], resolution, alike: None })
}

#[derive(Clone, PartialEq)]
struct Convention {
    unit: Unit,
    direction: Direction,
    zero: Zero,
}

impl Convention {
    fn azimuth(&self, value: f64) -> f64 {
        let degrees = (value * self.unit.to_si()).to_degrees();
        let north_of_zero = 90.0 - self.zero.from_east().to_degrees();
        match self.direction {
            Direction::Cw => north_of_zero + degrees,
            Direction::Ccw => north_of_zero - degrees,
        }
    }

    fn told_apart_from(&self) -> (&'static [Zero], f64) {
        match self.zero {
            Zero::North | Zero::East => (&[Zero::North, Zero::East], SYMMETRY_DEG),
            Zero::South | Zero::West => (&Zero::ALL, 360.0),
        }
    }

    fn name(&self) -> String {
        format!("{} {:?} {:?}", self.unit, self.direction, self.zero).to_lowercase()
    }
}

fn turned(reference: f64, azimuth: f64, turn: f64) -> f64 {
    let d = (reference - azimuth).rem_euclid(turn);
    if d > turn / 2.0 { d - turn } else { d }
}

fn fit_angles(m: &Measurement, claimed: Convention) -> Result<Fit, String> {
    if m.rows.len() < 20 {
        return Err(format!("{} {}; {}", m.rows.len(), tr("rijen", "rows"), tr("minstens 20 om iets uit te sluiten", "at least 20 to rule anything out")));
    }
    let [lo, hi] = m.expect.ok_or_else(|| tr("expect ontbreekt", "expect is missing").to_owned())?;
    let (zeros, turn) = claimed.told_apart_from();
    let share = |c: &Convention| m.rows.iter().filter(|r| (lo..=hi).contains(&turned(r.reference, c.azimuth(r.value), turn))).count() as f64 / m.rows.len() as f64;
    let fits = share(&claimed);
    if fits < FITS {
        return Err(format!("{} {} {} [{lo}, {hi}]°", tr("maar", "only"), percent(fits), tr("van de rijen valt binnen", "of the rows fall within")));
    }
    for unit in ANGLES.map(Unit::of) {
        for direction in [Direction::Cw, Direction::Ccw] {
            for &zero in zeros {
                let other = Convention { unit: unit.clone(), direction, zero };
                if other != claimed && share(&other) > fits * RULED_OUT {
                    return Err(format!("{} {} ({} {})", other.name(), tr("past ook", "fits too"), percent(share(&other)), tr("van de rijen", "of the rows")));
                }
            }
        }
    }
    let mut differences: Vec<f64> = m.rows.iter().map(|r| turned(r.reference, claimed.azimuth(r.value), turn)).collect();
    differences.sort_by(f64::total_cmp);
    Ok(Fit { share: fits, median: differences[differences.len() / 2], resolution: (hi - lo) / 2.0, alike: None })
}

fn property_of(claim: &str) -> Option<(&str, &str)> {
    let rest = claim.strip_prefix("properties.")?;
    Some(rest.split_once('.').unwrap_or((rest, "")))
}

fn fit_points(m: &Measurement, delivered: &str, position: &Position) -> Result<Fit, String> {
    if m.points.len() < 20 {
        return Err(format!("{} {}; {}", m.points.len(), tr("punten", "points"), tr("minstens 20 om iets uit te sluiten", "at least 20 to rule anything out")));
    }
    let [lo, hi] = m.expect.ok_or_else(|| tr("expect ontbreekt", "expect is missing").to_owned())?;
    let metres = crs::metres_per_unit(&position.kept_in).ok_or_else(|| format!("{} · {}", position.kept_in, tr("onbekende eenheid", "unknown unit")))?;
    let placement = Placement::default();
    let claimed = placement.published(delivered, &position.kept_in, &position.publishing()?, &position.kept_in)?;
    let copied = placement.published(delivered, &position.kept_in, &crs::Publishing::Copied, &position.kept_in)?;
    let routed = placement.transformer(delivered, &position.kept_in)?;
    let across = |latitude: f64| if crs::is_geographic(&position.kept_in) { latitude.to_radians().cos() } else { 1.0 };
    let apart = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]) * across(b[1])).hypot(a[1] - b[1]) * metres;
    let distances = |t: &crs::Transformer| -> Vec<f64> {
        m.points.iter().map(|p| t.probe(p.value).map_or(f64::INFINITY, |q| apart(q, p.reference))).collect()
    };
    let from_claim = |rival: &crs::Transformer| m.points.iter().map(|p| match (claimed.probe(p.value), rival.probe(p.value)) {
        (Ok(a), Ok(b)) => apart(a, b),
        _ => f64::INFINITY,
    }).fold(0.0, f64::max);
    let share = |d: &[f64]| d.iter().filter(|d| (lo..=hi).contains(*d)).count() as f64 / d.len() as f64;
    let mut found = distances(&claimed);
    let fits = share(&found);
    if fits < FITS {
        return Err(format!("{} {} {} [{lo}, {hi}] m", tr("maar", "only"), percent(fits), tr("van de punten valt binnen", "of the points fall within")));
    }
    let rivals = [(tr("de getallen zonder verschuiving overgenomen", "the numbers copied without a shift"), &copied), (tr("de gewone omzetting", "the usual conversion"), &routed)];
    let claims_a_rival = rivals.iter().any(|(_, rival)| from_claim(rival) < SAME_PLACE);
    let mut alike = None;
    for (name, rival) in rivals {
        let between = from_claim(rival);
        if between < SAME_PLACE {
            continue;
        }
        if claims_a_rival && between <= hi {
            alike = Some(name);
            continue;
        }
        let other = share(&distances(rival));
        if other > fits * RULED_OUT {
            return Err(format!("{name} {} ({} {})", tr("past ook", "fits too"), percent(other), tr("van de punten", "of the points")));
        }
    }
    found.sort_by(f64::total_cmp);
    Ok(Fit { share: fits, median: found[found.len() / 2], resolution: hi, alike })
}

fn fit_places(m: &Measurement) -> Result<Fit, String> {
    if m.points.len() < 20 {
        return Err(format!("{} {}; {}", m.points.len(), tr("punten", "points"), tr("minstens 20 om iets uit te sluiten", "at least 20 to rule anything out")));
    }
    let [lo, hi] = m.expect.ok_or_else(|| tr("expect ontbreekt", "expect is missing").to_owned())?;
    let geographic = crs::is_geographic(&m.sample.crs);
    let unit = if geographic { 1.0 } else { crs::metres_per_unit(&m.sample.crs).ok_or_else(|| format!("{} · {}", m.sample.crs, tr("onbekende eenheid", "unknown unit")))? };
    let mut found: Vec<f64> = m.points.iter().map(|p| {
        let [dx, dy] = [p.value[0] - p.reference[0], p.value[1] - p.reference[1]];
        if geographic { (dx * p.reference[1].to_radians().cos() * 111_320.0).hypot(dy * 110_574.0) } else { dx.hypot(dy) * unit }
    }).collect();
    let fits = found.iter().filter(|d| (lo..=hi).contains(*d)).count() as f64 / found.len() as f64;
    if fits < FITS {
        return Err(format!("{} {} {} [{lo}, {hi}] m", tr("maar", "only"), percent(fits), tr("van de objecten staat in beide kopieën binnen", "of the objects stand in both copies within")));
    }
    found.sort_by(f64::total_cmp);
    Ok(Fit { share: fits, median: found[found.len() / 2], resolution: hi, alike: None })
}

pub fn repeat(claim: &str, measured: &Measured, meaning: &Meaning, kind: Option<&Kind>, own: &[Own], delivered: &str) -> Repeated {
    let fail = |why: String| Repeated { holds: false, why };
    let Some(repeated) = &measured.repeated else {
        return fail(tr("een meting telt pas als een ander haar herhaalt (measured.repeated)", "a measurement counts only once somebody else repeats it (measured.repeated)").into());
    };
    if repeated.by.trim().eq_ignore_ascii_case(measured.first.by.trim()) {
        return fail(tr("de herhaling is van dezelfde meter", "the repeat is by the same person").into());
    }
    let ids = |m: &Measurement| -> Vec<String> { m.rows.iter().map(|r| r.id.clone()).chain(m.points.iter().map(|p| p.id.clone())).collect() };
    let first_ids: BTreeSet<String> = ids(&measured.first).into_iter().collect();
    let repeated_ids = ids(repeated);
    let shared = repeated_ids.iter().filter(|id| first_ids.contains(*id)).count();
    let same_rows = !repeated_ids.is_empty() && shared * 2 > repeated_ids.len();
    if same_rows || (repeated.sample == measured.first.sample && repeated_ids.is_empty()) {
        return fail(tr("de herhaling gebruikt hetzelfde gebied en dezelfde objecten", "the repeat uses the same area and the same objects").into());
    }
    let mut said = Vec::new();
    let mut recomputed = false;
    let mut rows_hold = false;
    if matches!(claim, "position" | "identity") {
        for (part, m) in [("first", &measured.first), ("repeated", repeated)] {
            if m.points.is_empty() {
                continue;
            }
            let fit = match (&meaning.position, claim) {
                (Some(position), "position") => fit_points(m, if delivered.is_empty() { &m.sample.crs } else { delivered }, position),
                (_, "identity") => fit_places(m),
                _ => continue,
            };
            match fit {
                Ok(fit) => {
                    if let Some(within) = measured.accuracy.filter(|within| claim == "position" && *within < fit.resolution) {
                        return fail(format!("{part}: {} {within} m, {} {} m", tr("het formulier zegt", "the form says"), tr("de punten onderscheiden maar", "the points resolve only"), fit.resolution));
                    }
                    let alike = fit.alike.map(|other| format!("; {} {other}", tr("binnen deze meting niet te onderscheiden van:", "within this measurement not to be told apart from:"))).unwrap_or_default();
                    said.push(format!("{part}: {} {}, {} {:.3} m{alike}", percent(fit.share), tr("past", "fits"), tr("mediaan", "median"), fit.median));
                    recomputed = true;
                }
                Err(why) => return fail(format!("{part}: {why}")),
            }
        }
    }
    if let Some((property, part)) = property_of(claim) {
        let source = meaning.properties.get(property);
        let unit = source.and_then(|s| s.unit.as_ref());
        let told = kind.and_then(|k| k.property(property));
        let Some(factor) = unit.map_or(Some(1.0), |unit| told.map_or(Some(unit.to_si()), |p| p.factor_from(unit))) else {
            return fail(format!("{part}: {}", tr("een schaal met een ander nulpunt is hier niet te meten; geef de woorden van de leverancier", "a scale with another zero cannot be measured here; give the supplier's words")));
        };
        let datum = source.and_then(|s| s.datum.as_deref());
        let elevation = kind.and_then(|k| k.property(property)).is_some_and(|p| p.quantity == Some(Quantity::Elevation));
        let missing: Vec<f64> = source.into_iter().flat_map(|s| &s.missing).filter_map(|m| m.marker()?.as_f64()).collect();
        let mut fits = Vec::new();
        for (which, m) in [("first", &measured.first), ("repeated", repeated)] {
            if m.rows.is_empty() {
                continue;
            }
            let angle = kind.and_then(|k| k.property(property)).is_some_and(|p| p.quantity == Some(Quantity::Angle));
            let convention = source.and_then(|s| Some(Convention { unit: s.unit.clone()?, direction: s.direction?, zero: s.zero? }));
            let fit = match (part, angle, convention) {
                ("missing", ..) => match source.into_iter().flat_map(|s| &s.missing).find_map(|v| if let Missing::Outside(rule) = v { Some(rule.range) } else { None }) {
                    Some([lo, hi]) => fit_missing(m, factor, datum, &|v| !(lo..=hi).contains(&(v * factor))),
                    None => fit_missing(m, factor, datum, &|v| missing.contains(&v)),
                },
                (_, true, Some(convention)) => fit_angles(m, convention),
                _ => fit_rows(m, factor, datum, measured.accuracy.filter(|_| part != "unit")),
            };
            match fit {
                Ok(fit) if part == "missing" => said.push(format!("{which}: {} {}, {} {:.2} m", percent(fit.share), tr("van de als ontbrekend genomen waarden valt buiten de vergelijking met de verwijzing waar de andere binnen vallen", "of the values taken as missing fail the comparison with the reference that the others pass"), tr("mediaan ernaast", "median off"), fit.median)),
                Ok(fit) => {
                    let unit = if angle { "°" } else { " m" };
                    said.push(format!("{which}: {} {}, {} {:.2}{unit}, {} {:.2}{unit}", percent(fit.share), tr("past", "fits"), tr("mediaan", "median"), fit.median, tr("onderscheidt", "resolves"), fit.resolution));
                    fits.push(fit);
                }
                Err(why) => return fail(format!("{which}: {why}")),
            }
            if part == "missing" {
                recomputed = true;
                rows_hold = true;
            }
        }
        if let [a, b] = fits.as_slice() {
            let tolerance = a.resolution.max(b.resolution);
            if (a.median - b.median).abs() > tolerance {
                return fail(format!("{} {:.2} m {} {:.2} m", tr("de twee metingen verschillen:", "the two measurements disagree:"), a.median, tr("tegen", "against"), b.median));
            }
        }
        if !fits.is_empty() && part == "unit" {
            recomputed = true;
            rows_hold = true;
        } else if !fits.is_empty() {
            recomputed = true;
            let resolution = fits.iter().map(|f| f.resolution).fold(0.0, f64::max);
            match measured.accuracy {
                Some(accuracy) if accuracy < resolution => return fail(format!("{} {accuracy} m, {} {resolution:.2} m", tr("het formulier zegt", "the form says"), tr("de rijen onderscheiden maar", "the rows resolve only"))),
                None if elevation => return fail(tr("zeg in measured.accuracy binnen hoeveel meter het peil klopt", "say in measured.accuracy within how many metres the datum holds").into()),
                _ => {}
            }
        }
    }
    for found in own.iter().filter(|o| o.claim == claim) {
        if found.measured_holds {
            recomputed = true;
            said.push(found.says.clone());
        } else if rows_hold && !found.contradicts {
            said.push(format!("{} ({})", found.says, tr("de waarden alleen beslissen het niet; de rijen wel", "the values alone do not decide it; the rows do")));
        } else {
            return fail(found.says.clone());
        }
    }
    if !recomputed {
        return fail(tr("de controle kan deze meting niet herhalen: geef rows met expect, of meet iets wat de controle zelf in het voorbeeld kan nagaan", "the check cannot repeat this measurement: give rows with expect, or measure something the check can test in the sample itself").into());
    }
    Repeated { holds: true, why: said.join("; ") }
}

pub struct Own {
    pub claim: String,
    pub contradicts: bool,
    pub measured_holds: bool,
    pub says: String,
}

fn number(feature: &Json, source: &PropertySource) -> Option<f64> {
    let raw = &feature["properties"][source.from.as_deref()?];
    if source.missing.iter().any(|m| matches!(m, Missing::Value(v) if meaning::same(v, raw))) {
        return None;
    }
    raw.as_f64().or_else(|| meaning::text(raw).and_then(|t| source.decimal.map_or(Some(t.clone()), |d| d.plain(&t))).and_then(|t| t.trim().parse().ok())).filter(|v: &f64| v.is_finite()).map(|count| source.unpacked(count))
}

pub fn own(meaning: &Meaning, kind: &Kind, sample: &[Json]) -> Vec<Own> {
    let mut found = Vec::new();
    for (name, source) in &meaning.properties {
        let (Some(property), Some(unit)) = (kind.property(name), &source.unit) else { continue };
        let Some([lo, hi]) = property.plausible else { continue };
        let values: Vec<f64> = sample.iter().filter_map(|f| number(f, source)).filter(|v| *v != 0.0).collect();
        if values.len() < 5 {
            continue;
        }
        let share = |unit: &Unit| values.iter().filter(|v| (lo..=hi).contains(&(*v * unit.to_si()))).count() as f64 / values.len() as f64;
        let claimed = share(unit);
        let (best, best_share) = LENGTHS.into_iter().map(Unit::of).filter(|u| !u.means(unit)).map(|u| { let fits = share(&u); (u, fits) }).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((unit.clone(), 0.0));
        let says = format!("{name}: {} {} {} {} {} {lo}–{hi} m; {} {}", values.len(), tr("waarden, in", "values, in"), unit, percent(claimed), tr("binnen", "within"), best, percent(best_share));
        found.push(Own {
            claim: format!("properties.{name}.unit"),
            contradicts: claimed < 0.5 && best_share >= FITS,
            measured_holds: claimed >= FITS && best_share <= claimed * RULED_OUT,
            says,
        });
    }
    if let Some(LineStart::All(at)) = &meaning.start {
        if let Some(joints) = joints(meaning, kind, sample) {
            let decided = joints.drawn + joints.reversed;
            let (ours, theirs) = if *at == StartAt::FirstVertex { (joints.drawn, joints.reversed) } else { (joints.reversed, joints.drawn) };
            let share = |n: usize| if decided == 0 { 0.0 } else { n as f64 / decided as f64 };
            let says = format!("start: {} {}, {} {} {}, {} {}", decided, tr("knopen waar lijnen elkaar raken", "joints where lines meet"), percent(share(ours)), tr("passen bij", "fit"), tr("de bewering", "the claim"), percent(share(theirs)), tr("bij de andere richting", "the other direction"));
            found.push(Own {
                claim: "start".into(),
                contradicts: decided >= JOINTS && share(theirs) >= WINS,
                measured_holds: decided >= JOINTS && share(ours) >= WINS,
                says,
            });
        }
    }
    found
}

struct Joints {
    drawn: usize,
    reversed: usize,
}

fn ends(geometry: &Json) -> Option<([f64; 2], [f64; 2])> {
    let point = |p: &Json| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?]);
    let coordinates = geometry["coordinates"].as_array()?;
    let lines: Vec<&Vec<Json>> = match geometry["type"].as_str()? {
        "LineString" => vec![coordinates],
        "MultiLineString" => coordinates.iter().filter_map(Json::as_array).collect(),
        _ => return None,
    };
    Some((point(lines.first()?.first()?)?, point(lines.last()?.last()?)?))
}

fn joints(meaning: &Meaning, kind: &Kind, sample: &[Json]) -> Option<Joints> {
    let at = |end: LineEnd| kind.properties.iter().find(|(_, p)| p.end == Some(end) && p.quantity == Some(Quantity::Elevation)).map(|(n, _)| n.clone());
    let (start, end) = (at(LineEnd::Start)?, at(LineEnd::End)?);
    let field = |name: &str| meaning.properties.get(name).filter(|s| s.from.is_some());
    let (start, end) = (field(&start)?, field(&end)?);
    let key = |p: [f64; 2]| {
        let step = if p[0].abs() <= 360.0 && p[1].abs() <= 360.0 { 1e-7 } else { 0.01 };
        ((p[0] / step).round() as i64, (p[1] / step).round() as i64)
    };
    let lines: Vec<(([f64; 2], [f64; 2]), f64, f64)> = sample.iter().filter_map(|f| Some((ends(&f["geometry"])?, number(f, start)?, number(f, end)?))).collect();
    let mut by_first: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (i, ((first, _), _, _)) in lines.iter().enumerate() {
        by_first.entry(key(*first)).or_default().push(i);
    }
    let (mut drawn, mut reversed) = (0, 0);
    for (a, ((_, last), a_start, a_end)) in lines.iter().enumerate() {
        for &b in by_first.get(&key(*last)).into_iter().flatten().filter(|b| **b != a) {
            let (_, b_start, b_end) = lines[b];
            let as_drawn = (a_end - b_start).abs();
            let other_way = (b_end - a_start).abs();
            if as_drawn < other_way {
                drawn += 1;
            } else if other_way < as_drawn {
                reversed += 1;
            }
        }
    }
    Some(Joints { drawn, reversed })
}
