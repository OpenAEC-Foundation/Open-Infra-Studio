use std::collections::BTreeMap;

use ocs_plugin_api::host::codec::{CadDocument, EntityType};
use serde_json::json;

use super::data_value;
use super::doorsnede::spec_of;
use super::heights::HeightReference;
use super::riool::{gwsw_entity, num, round_as_drawn_now, vertices, yes, Materiaal, Stelsel};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::lang::{tr, tr_format};
use crate::sources::{meaning, store};
use crate::things::kinds::Bore;
use crate::things::record::{carried_by, Value};
use crate::things::views::section::{runs, straightened, Cut, Run, Strip, Trace};

const LEVELS_THAT_MEAN_UNKNOWN: &str = "nl-gwsw-pipe";
const SAME_PLACE_M: f64 = 0.25;
const SAME_LEVEL_M: f64 = 0.02;
const MARK_WITHOUT_A_SIZE_M: f64 = 0.15;
const SIZES_MM: std::ops::RangeInclusive<f64> = 20.0..=10_000.0;

#[derive(Debug)]
struct Sewer {
    own: bool,
    taken_over: bool,
    source: Option<String>,
    layer: String,
    line: Vec<XY>,
    words: String,
    opening: Option<Bore>,
    inverts: [Option<f64>; 2],
    estimated: bool,
    reference: HeightReference,
    clipped: bool,
    house_connection: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LeftOut {
    LevelUnknown,
    LevelKnownAtOneEnd,
    Clipped,
    HouseConnection,
    OtherReference(String, String),
}

impl LeftOut {
    fn in_words(&self) -> String {
        match self {
            LeftOut::LevelUnknown => tr("BOB onbekend", "invert level unknown").into(),
            LeftOut::LevelKnownAtOneEnd => tr("BOB maar aan één kant bekend", "invert level known at one end only").into(),
            LeftOut::Clipped => tr("afgeknipt op de rand van het importgebied", "clipped at the edge of the import area").into(),
            LeftOut::HouseConnection => tr("huisaansluiting zonder BOB", "house connection without an invert level").into(),
            LeftOut::OtherReference(sewer, section) => tr_format!("hoogtes in {}, profiel in {}", "heights in {}, section in {}", sewer, section),
        }
    }
}

impl Sewer {
    fn ends(&self) -> Option<[XY; 2]> {
        Some([*self.line.first()?, *self.line.last()?])
    }

    fn known_inverts(&self) -> Option<[f64; 2]> {
        let [begin, end] = self.inverts;
        Some([begin?, end?])
    }

    fn levels(&self, section: &HeightReference) -> Result<[f64; 2], LeftOut> {
        if self.clipped {
            return Err(LeftOut::Clipped);
        }
        let levels = self.known_inverts().ok_or(match self.inverts {
            _ if self.house_connection => LeftOut::HouseConnection,
            [None, None] => LeftOut::LevelUnknown,
            _ => LeftOut::LevelKnownAtOneEnd,
        })?;
        self.reference.check_against(section).map_err(|_| LeftOut::OtherReference(self.reference.label(), section.label()))?;
        Ok(levels)
    }

    fn is_the_import_of(&self, own: &Sewer, unit: f64) -> bool {
        if self.source.is_some() && own.source.is_some() {
            return self.source == own.source;
        }
        if !own.taken_over {
            return false;
        }
        let (Some([a, b]), Some([c, d])) = (self.ends(), own.ends()) else { return false };
        let near = |p: XY, q: XY| (p[0] - q[0]).hypot(p[1] - q[1]) <= SAME_PLACE_M * unit;
        let same_way = near(a, c) && near(b, d);
        if !same_way && !(near(a, d) && near(b, c)) {
            return false;
        }
        let Some(([p, q], [r, s])) = self.known_inverts().zip(own.known_inverts()) else { return true };
        let level = |x: f64, y: f64| (x - y).abs() <= SAME_LEVEL_M;
        if same_way { level(p, r) && level(q, s) } else { level(p, s) && level(q, r) }
    }

    fn met_by(&self, line: &Cut, strip: Option<Strip>, unit: f64) -> (Vec<Run>, Vec<(f64, f64)>) {
        let parts = [self.line.clone()];
        let beside = strip.map(|strip| runs(line, &parts, strip, unit)).unwrap_or_default();
        let crossed = line.crossings(&parts).into_iter().filter(|(_, along)| !beside.iter().any(|run| run.follows(*along))).collect();
        (beside, crossed)
    }

    fn described(&self, levels: &str) -> String {
        let estimated = if self.estimated { tr(" (geschat)", " (estimated)") } else { "" };
        let words = format!("{}  {} {levels}{estimated}", self.words, tr("BOB", "IL"));
        words.trim_start().into()
    }

    fn crossed(&self, at: f64, invert: f64, unit: f64) -> Trace {
        let (lines, top) = match &self.opening {
            Some(bore) => {
                let mut outline: Vec<XY> = bore.outline().into_iter().map(|[x, z]| [at + x * unit, invert + z]).collect();
                outline.extend(outline.first().copied());
                (vec![outline], invert + bore.height)
            }
            None => {
                let (half, top) = (MARK_WITHOUT_A_SIZE_M * unit, invert + MARK_WITHOUT_A_SIZE_M);
                (vec![vec![[at - half, invert], [at + half, invert]], vec![[at, invert], [at, top]]], top)
            }
        };
        Trace { layer: spec_of(&self.layer), lines, label: Some(([at, top], self.described(&nap(invert, 2)))) }
    }

    fn followed(&self, points: &[(f64, f64, XY)], [begin, end]: [f64; 2]) -> Option<Trace> {
        let height = self.opening.as_ref().map_or(0.0, |bore| bore.height);
        let inverts: Vec<XY> = points.iter().map(|(d, along, _)| [*d, begin + (end - begin) * along]).collect();
        let (first, last) = (*inverts.first()?, *inverts.last()?);
        let (left, right) = if first[0] <= last[0] { (first, last) } else { (last, first) };
        let raised = |p: &XY| [p[0], p[1] + height];
        let top = inverts.iter().map(raised).collect();
        let mut lines = vec![straightened(inverts)];
        if height > 0.0 {
            lines.push(straightened(top));
            lines.extend([first, last].map(|p| vec![p, raised(&p)]));
        }
        let (from, to) = (nap(left[1], 2), nap(right[1], 2));
        let levels = if from == to { from } else { format!("{from} – {to}") };
        Some(Trace { layer: spec_of(&self.layer), lines, label: Some(([(left[0] + right[0]) / 2.0, (left[1] + right[1]) / 2.0 + height], self.described(&levels))) })
    }
}

fn last_word(term: &str) -> &str {
    term.rsplit(['/', '#', ':']).next().unwrap_or(term)
}

fn shape_of(term: &str) -> Option<&'static str> {
    Some(match last_word(term).to_ascii_lowercase().as_str() {
        s if s.starts_with("rond") => "round",
        s if s.starts_with("ei") => "egg",
        s if s.starts_with("rechthoek") || s == "vierkant" || s == "koker" => "box",
        "heul" => "arch",
        "ovaal" => "ellipse",
        _ => return None,
    })
}

fn size_mm(e: &EntityType, key: &str) -> Option<f64> {
    num(e, key).filter(|mm| SIZES_MM.contains(mm))
}

fn size_as_imported(e: &EntityType, material: Option<Materiaal>) -> (String, Option<Bore>) {
    let (width, height) = (size_mm(e, "breedte_leiding"), size_mm(e, "hoogte_leiding"));
    let term = data_value(e, "vorm_leiding").filter(|term| !term.trim().is_empty());
    let shape = term.as_deref().and_then(shape_of);
    let is_round = shape == Some("round") || term.is_none() && height.is_none_or(|height| Some(height) == width);
    if is_round {
        let Some(mm) = width.or(height) else { return (String::new(), None) };
        let inside = material.map_or(mm, |material| material.binnen(mm)) / 1000.0;
        return (format!("ø{mm:.0}"), Some(Bore::new("round", inside, inside)));
    }
    size_with_a_shape(term, width, height)
}

fn size_with_a_shape(term: Option<String>, width: Option<f64>, height: Option<f64>) -> (String, Option<Bore>) {
    let shape = term.as_deref().and_then(shape_of);
    let name = match shape {
        Some("egg") => tr("eivormig", "egg-shaped").to_string(),
        Some("box") => tr("rechthoekig", "rectangular").to_string(),
        Some("arch") => tr("heulvormig", "arched").to_string(),
        Some("ellipse") => tr("ovaal", "oval").to_string(),
        _ => term.map(|term| last_word(&term).to_lowercase().replace('_', "-")).unwrap_or_default(),
    };
    let told = |mm: Option<f64>| mm.map_or_else(|| "?".into(), |mm| format!("{mm:.0}"));
    let opening = width.zip(height).map(|(width, height)| Bore::new(shape.unwrap_or("box"), width / 1000.0, height / 1000.0));
    (format!("{name} {}×{}", told(width), told(height)).trim_start().into(), opening)
}

fn size_as_drawn(e: &EntityType) -> (String, Option<Bore>) {
    let mut record = crate::object_data::data(e);
    round_as_drawn_now(&mut record);
    let size_mm = |key: &str| record.get(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|mm| SIZES_MM.contains(mm));
    let nominal = size_mm("diameter");
    let (shape, height) = (record.get("vorm").cloned(), size_mm("hoogte_leiding"));
    if shape.is_some() || height.is_some() {
        return size_with_a_shape(shape, nominal, height);
    }
    let inside = size_mm("binnendiameter").or(nominal);
    (nominal.map(|mm| format!("ø{mm:.0}")).unwrap_or_default(), inside.map(|mm| Bore::new("round", mm / 1000.0, mm / 1000.0)))
}

fn dataset(e: &EntityType) -> Option<String> {
    data_value(e, "dataset").or_else(|| {
        let network = data_value(e, "stelsel_uri")?;
        let from = network.find("http")?;
        let name = from + network[from..].find("dataset=")? + "dataset=".len();
        let end = network[name..].find(['/', ']', '#', '&']).map_or(network.len(), |end| name + end);
        Some(network[from..end].into())
    })
}

fn told_by(system: Stelsel) -> &'static str {
    if system.can_be_designed() { system.code() } else if system.is_given() { system.label() } else { "" }
}

fn estimated(e: &EntityType) -> bool {
    let is_an_estimate = |key: &&str| data_value(e, key).is_some_and(|way| way.contains("Schatting"));
    let per_end = ["wijze_inwinning_bob_begin", "wijze_inwinning_bob_eind"];
    if per_end.iter().any(|key| data_value(e, key).is_some()) { per_end.iter().any(|key| is_an_estimate(key)) } else { is_an_estimate(&"wijze_van_inwinning") }
}

fn is_an_imported_pipe(e: &EntityType) -> bool {
    let stated = ["bob_beginpunt_leiding", "bob_eindpunt_leiding"].iter().any(|key| num(e, key).is_some());
    stated || gwsw_entity(e) && (data_value(e, "beginpunt").is_some() || e.common().layer.contains("LEIDING"))
}

fn sewer(e: &EntityType) -> Option<Sewer> {
    if carried_by(e) {
        return None;
    }
    let own = data_value(e, "riool").is_some();
    let is_a_pipe = if own { data_value(e, "rol").as_deref() == Some("leiding") } else { is_an_imported_pipe(e) };
    if !is_a_pipe {
        return None;
    }
    let line: Vec<XY> = vertices(e).into_iter().map(|(p, _)| p).collect();
    if line.len() < 2 {
        return None;
    }
    let layer = e.common().layer.clone();
    let source = crate::identity::source_of(e);
    let of = |key: &str| data_value(e, key).unwrap_or_default();
    let material = of(if own { "materiaal" } else { "materiaal_leiding" });
    let known_material = Materiaal::parse(last_word(&material));
    let system = if own { Stelsel::parse(&of("stelsel")).unwrap_or(Stelsel::NietOpgegeven) } else { Stelsel::from_gwsw(&of("type"), &of("stelseltype")) };
    let (size, opening) = if own { size_as_drawn(e) } else { size_as_imported(e, known_material) };
    let size = if opening.is_some() { size } else { format!("{size} {}", tr("(maat onbekend)", "(size unknown)")) };
    let material = known_material.map_or_else(|| last_word(&material).to_lowercase(), |material| material.label().into());
    let words = [told_by(system), &size, &material].into_iter().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ");
    let declared = HeightReference::from_object(e);
    Some(Sewer {
        own,
        taken_over: own && yes(e, "bestaand"),
        source,
        line,
        words,
        opening,
        inverts: if own { ["bob_van", "bob_naar"] } else { ["bob_beginpunt_leiding", "bob_eindpunt_leiding"] }.map(|key| num(e, key)),
        estimated: if own { ["bob_van_geschat", "bob_naar_geschat", "bob_geschat"].iter().any(|key| yes(e, key)) } else { estimated(e) },
        reference: match own {
            true if declared.known() => declared,
            true => HeightReference::fixed(e),
            false => HeightReference::nap(),
        },
        clipped: data_value(e, crate::riolering::CUT).is_some(),
        house_connection: !own && layer.contains("AANSLUITLEIDING"),
        layer,
    })
}

fn without_levels_that_mean_unknown(read: &mut [(&EntityType, Sewer)]) -> Result<(), String> {
    let from_a_register: Vec<usize> = (0..read.len()).filter(|n| !read[*n].1.own || read[*n].1.taken_over).collect();
    let form = store::in_this_program(LEVELS_THAT_MEAN_UNKNOWN).ok_or(LEVELS_THAT_MEAN_UNKNOWN)?;
    let features: Vec<_> = from_a_register
        .iter()
        .map(|n| {
            let (e, sewer) = &read[*n];
            json!({
                "geometry": {"type": "LineString", "coordinates": [[0.0, 0.0], [1.0, 0.0]]},
                "properties": {"uri": n.to_string(), "dataset": dataset(e).unwrap_or_else(|| "-".into()), "bobBeginpuntLeiding": sewer.inverts[0], "bobEindpuntLeiding": sewer.inverts[1]},
            })
        })
        .collect();
    for n in &from_a_register {
        read[*n].1.inverts = [None, None];
    }
    for thing in meaning::objects(form, &form.layers[0].name, &form.kinds, &features)?.things {
        read[from_a_register[thing.row]].1.inverts = ["invert_start", "invert_end"].map(|end| match thing.properties.get(end) {
            Some(Value::Elevation(level)) => Some(level.metres()),
            _ => None,
        });
    }
    Ok(())
}

fn without_the_import_under_an_own_sewer(read: Vec<Sewer>, unit: f64) -> Vec<Sewer> {
    let (mut kept, imported): (Vec<_>, Vec<_>) = read.into_iter().partition(|sewer| sewer.own);
    let mut unmatched = Vec::new();
    for import in imported {
        match kept.iter_mut().find(|own| import.is_the_import_of(own, unit)) {
            Some(own) if own.known_inverts().is_none() && import.known_inverts().is_some() && !import.clipped => *own = import,
            Some(_) => {}
            None => unmatched.push(import),
        }
    }
    kept.extend(unmatched);
    kept
}

#[derive(Default)]
pub struct Sewers(Vec<Sewer>);

impl Sewers {
    pub fn read(doc: &CadDocument, around: &CadDocument, area: [f64; 4], unit: f64) -> Result<Sewers, String> {
        let meets = |sewer: &Sewer| {
            let reach = |axis: usize| sewer.line.iter().map(move |p| p[axis]).fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(v), high.max(v)));
            let ((left, right), (bottom, top)) = (reach(0), reach(1));
            left <= area[2] && right >= area[0] && bottom <= area[3] && top >= area[1]
        };
        let mut read: Vec<(&EntityType, Sewer)> = doc.model_space_entities().chain(around.model_space_entities()).filter_map(|e| Some((e, sewer(e)?))).filter(|(_, sewer)| meets(sewer)).collect();
        if !read.is_empty() {
            without_levels_that_mean_unknown(&mut read)?;
        }
        Ok(Sewers(without_the_import_under_an_own_sewer(read.into_iter().map(|(_, sewer)| sewer).collect(), unit)))
    }

    pub fn fingerprints(&self) -> impl Iterator<Item = String> + '_ {
        self.0.iter().map(|sewer| super::labels::fingerprint(&[], &[format!("{sewer:?}")]))
    }

    pub fn reference(&self, ground: &HeightReference, lines: &[Vec<XY>], strip: Option<Strip>, unit: f64) -> HeightReference {
        if ground.known() {
            return ground.clone();
        }
        let lines: Vec<Cut> = lines.iter().map(|points| Cut::new(points)).collect();
        let is_met = |sewer: &&Sewer| lines.iter().map(|line| sewer.met_by(line, strip, unit)).any(|(beside, crossed)| !beside.is_empty() || !crossed.is_empty());
        self.0.iter().filter(|sewer| sewer.reference.known()).find(is_met).map(|sewer| sewer.reference.clone()).unwrap_or_default()
    }

    pub fn trace(&self, points: &[XY], strip: Option<Strip>, section: &HeightReference, unit: f64) -> Traced {
        let line = Cut::new(points);
        let mut out = Traced::default();
        for sewer in &self.0 {
            let (beside, crossed) = sewer.met_by(&line, strip, unit);
            let times = crossed.len() + usize::from(!beside.is_empty());
            if times == 0 {
                continue;
            }
            match sewer.levels(section) {
                Err(why) => *out.left_out.entry(why).or_default() += times,
                Ok([begin, end]) => {
                    out.drawn += times;
                    out.traces.extend(beside.iter().filter_map(|run| sewer.followed(&run.points, [begin, end])));
                    out.traces.extend(crossed.into_iter().map(|(at, along)| sewer.crossed(at, begin + (end - begin) * along, unit)));
                }
            }
        }
        out
    }
}

#[derive(Default)]
pub struct Traced {
    pub traces: Vec<Trace>,
    drawn: usize,
    left_out: BTreeMap<LeftOut, usize>,
}

impl Traced {
    pub fn add(&mut self, more: Traced) {
        self.traces.extend(more.traces);
        self.drawn += more.drawn;
        for (why, times) in more.left_out {
            *self.left_out.entry(why).or_default() += times;
        }
    }

    fn reasons(&self) -> String {
        self.left_out.iter().map(|(why, times)| format!("{times}× {}", why.in_words())).collect::<Vec<_>>().join(", ")
    }

    pub fn note(&self) -> Option<String> {
        (!self.left_out.is_empty()).then(|| format!("{} {}", tr("Riolering, niet getekend:", "Sewers, not drawn:"), self.reasons()))
    }

    pub fn told(&self) -> String {
        let missing: usize = self.left_out.values().sum();
        super::api::note("riool_getekend", self.drawn);
        super::api::note("riool_niet_getekend", self.left_out.iter().map(|(why, times)| json!({"reden": why.in_words(), "aantal": times})).collect::<Vec<_>>());
        if self.drawn + missing == 0 {
            return String::new();
        }
        let not_drawn = if missing > 0 { tr_format!(", {}× niet getekend ({})", ", {}× not drawn ({})", missing, self.reasons()) } else { String::new() };
        tr_format!(" Riolering: {}× op de eigen hoogte getekend{}. Putten worden niet getekend.", " Sewers: {}× drawn at their own level{}. Manholes are not drawn.", self.drawn, not_drawn)
    }
}
