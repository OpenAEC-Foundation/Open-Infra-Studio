use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::FRAC_PI_2;
use std::sync::{Condvar, Mutex, MutexGuard};

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, Circle, Color, EntityType, Handle, Vector3};
use ocs_plugin_api::host::ExtendedDataRecord;
use serde_json::{json, Value};

use super::api::{self, handle_text};
use super::heights::{HeightReference, HeightReferences};
use super::levering::Terrains;
use super::{data_value, nice_step, record, Ctx, Hoogtebron, Out, SAME_GROUND_M};
use crate::bridge;
use crate::gis::crs::XY;
use crate::gis::gwsw;
use crate::gis::site::Metric;
use crate::gis::terrain::NoSource;
use crate::gis::vector::Feature;
use crate::hoogte::nap;
use crate::lang::{tr, DecimalMark};
use crate::nlcs::{self, Element, LayerSpec};

mod route;

use route::{Movement, Route};

macro_rules! t {
    ($nl:literal, $en:literal $(, $a:expr)* $(,)?) => {
        match crate::lang::current() {
            crate::lang::Lang::Nl => format!($nl $(, $a)*),
            crate::lang::Lang::En => format!($en $(, $a)*),
        }
    };
}

pub const DEKKING: f64 = 0.8;
pub const REGEN: f64 = 60.0;
pub const DWA_PER_INWONER: f64 = 12.0;
pub const NU: f64 = 1.31e-6;
pub const V_MIN: f64 = 0.6;
pub const VRIJ_RIOOL: f64 = 0.15;
pub const VRIJ_KLIC: f64 = 0.20;
const G: f64 = 9.81;

pub fn min_verhang(dn: f64) -> f64 {
    1.0 / dn.max(100.0)
}

pub fn max_putafstand(dn: f64) -> f64 {
    if dn <= 800.0 { 70.0 } else { 100.0 }
}

pub fn v_max(mat: Materiaal) -> f64 {
    if matches!(mat, Materiaal::Beton) { 3.0 } else { 4.0 }
}

pub fn standaard_diameter(s: Stelsel) -> f64 {
    match s {
        Stelsel::Dwa => 250.0,
        _ => 315.0,
    }
}

pub fn standaard_put(dn: f64) -> [f64; 2] {
    let size = [(400.0, 800.0), (600.0, 1000.0), (800.0, 1250.0), (1000.0, 1500.0), (1250.0, 1750.0)].iter().find(|(d, _)| dn <= *d + 1e-9).map(|(_, s)| *s).unwrap_or(2000.0);
    [size, 0.0]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stelsel {
    Dwa,
    Hwa,
    Gwa,
    Itr,
    Drainage,
    Druk,
    Vacuum,
    NietOpgegeven,
}

impl Stelsel {
    pub const ALL: [Stelsel; 8] = [Stelsel::Dwa, Stelsel::Hwa, Stelsel::Gwa, Stelsel::Itr, Stelsel::Drainage, Stelsel::Druk, Stelsel::Vacuum, Stelsel::NietOpgegeven];

    pub fn parse(s: &str) -> Option<Stelsel> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "dwa" | "vuilwater" | "afvalwater" | "vwa" | "vuilwaterriool" => Stelsel::Dwa,
            "hwa" | "rwa" | "hemelwater" | "regenwater" | "hemelwaterriool" => Stelsel::Hwa,
            "gwa" | "gemengd" | "gemengdriool" => Stelsel::Gwa,
            "itr" | "infiltratie" | "iriool" | "infiltratieriool" => Stelsel::Itr,
            "drainage" => Stelsel::Drainage,
            "persleiding" => Stelsel::Druk,
            "vacuumleiding" => Stelsel::Vacuum,
            "overig" => Stelsel::NietOpgegeven,
            s if s == gwsw::SYSTEM_NOT_GIVEN.0 || s == gwsw::SYSTEM_NOT_GIVEN.1 => Stelsel::NietOpgegeven,
            _ => return None,
        })
    }

    pub fn is_given(self) -> bool {
        self != Stelsel::NietOpgegeven
    }

    pub fn can_be_designed(self) -> bool {
        matches!(self, Stelsel::Dwa | Stelsel::Hwa | Stelsel::Gwa | Stelsel::Itr)
    }

    pub fn flows_full_under_gravity(self) -> bool {
        self.can_be_designed() || self == Stelsel::Drainage
    }

    pub fn flows_under_pressure(self) -> bool {
        matches!(self, Stelsel::Druk | Stelsel::Vacuum)
    }

    pub fn code(self) -> &'static str {
        match self {
            Stelsel::Dwa => "DWA",
            Stelsel::Hwa => "HWA",
            Stelsel::Gwa => "GWA",
            Stelsel::Itr => "ITR",
            Stelsel::Drainage => "DRAINAGE",
            Stelsel::Druk => "PERSLEIDING",
            Stelsel::Vacuum => "VACUUMLEIDING",
            Stelsel::NietOpgegeven => "OVERIG",
        }
    }

    pub fn told(self) -> &'static str {
        if self.is_given() { self.code() } else { gwsw::told(gwsw::SYSTEM_NOT_GIVEN) }
    }

    pub fn label(self) -> &'static str {
        match self {
            Stelsel::Dwa => tr("vuilwater", "foul water"),
            Stelsel::Hwa => tr("hemelwater", "storm water"),
            Stelsel::Gwa => tr("gemengd", "combined"),
            Stelsel::Itr => tr("infiltratie", "infiltration"),
            Stelsel::Drainage => tr("drainage", "drainage"),
            Stelsel::Druk => tr("persleiding", "pressure main"),
            Stelsel::Vacuum => tr("vacuümleiding", "vacuum pipe"),
            Stelsel::NietOpgegeven => gwsw::told(gwsw::SYSTEM_NOT_GIVEN),
        }
    }

    pub fn receives(self, from: Stelsel) -> bool {
        self == from || matches!((from, self), (Stelsel::Dwa | Stelsel::Hwa, Stelsel::Gwa) | (Stelsel::Hwa, Stelsel::Itr))
    }

    pub fn gwsw_leiding(self) -> &'static str {
        match self {
            Stelsel::Dwa => "Vuilwaterriool",
            Stelsel::Hwa => "Hemelwaterriool",
            Stelsel::Gwa => "GemengdRiool",
            Stelsel::Itr => "Infiltratieriool",
            Stelsel::Drainage => "Drain",
            Stelsel::Druk => "Drukleiding",
            Stelsel::Vacuum => "Vacuumleiding",
            Stelsel::NietOpgegeven => "Rioolleiding",
        }
    }

    pub fn gwsw_stelsel(self) -> &'static str {
        match self {
            Stelsel::Dwa => "Vuilwaterstelsel",
            Stelsel::Hwa => "Hemelwaterstelsel",
            Stelsel::Gwa => "GemengdStelsel",
            Stelsel::Itr => "Infiltratiestelsel",
            Stelsel::Drainage => "Drainagestelsel",
            Stelsel::Druk => "Drukriolering",
            Stelsel::Vacuum => "Vacuumriolering",
            Stelsel::NietOpgegeven => "Rioolstelsel",
        }
    }

    pub fn from_gwsw(kind: &str, stelseltype: &str) -> Stelsel {
        gwsw::system(kind, stelseltype).and_then(Stelsel::parse).unwrap_or(Stelsel::NietOpgegeven)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Materiaal {
    Beton,
    Pvc,
    Pp,
    Pe,
    Gres,
}

impl Materiaal {
    pub fn parse(s: &str) -> Option<Materiaal> {
        let s = s.trim().to_ascii_lowercase();
        Some(match s.as_str() {
            "beton" | "bt" | "gewapendbeton" | "concrete" => Materiaal::Beton,
            "pvc" | "polyvinylchloride" => Materiaal::Pvc,
            "pp" | "polypropyleen" | "polypropeen" => Materiaal::Pp,
            "pe" | "hdpe" | "polyethyleen" | "polyetheen" => Materiaal::Pe,
            "gres" | "gr" | "stoneware" | "keramiek" => Materiaal::Gres,
            _ => return None,
        })
    }

    pub fn code(self) -> &'static str {
        match self {
            Materiaal::Beton => "BETON",
            Materiaal::Pvc => "PVC",
            Materiaal::Pp => "PP",
            Materiaal::Pe => "PE",
            Materiaal::Gres => "GRES",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Materiaal::Beton => tr("beton", "concrete"),
            Materiaal::Pvc => "PVC",
            Materiaal::Pp => "PP",
            Materiaal::Pe => "PE",
            Materiaal::Gres => tr("gres", "vitrified clay"),
        }
    }

    pub fn gwsw(self) -> &'static str {
        match self {
            Materiaal::Beton => "Beton",
            Materiaal::Pvc => "PVC",
            Materiaal::Pp => "Polypropyleen",
            Materiaal::Pe => "PE",
            Materiaal::Gres => "Gres",
        }
    }

    pub fn nominal_outside(self) -> bool {
        matches!(self, Materiaal::Pvc | Materiaal::Pp | Materiaal::Pe)
    }

    pub fn wand(self, dn: f64) -> f64 {
        match self {
            Materiaal::Pvc => table(&[(160.0, 4.7), (200.0, 5.9), (250.0, 7.3), (315.0, 9.2), (400.0, 11.7), (500.0, 14.6)], dn).unwrap_or((dn / 34.0 * 10.0).round() / 10.0),
            Materiaal::Pp | Materiaal::Pe => (dn / 33.0 * 10.0).round() / 10.0,
            Materiaal::Beton => interpolate(&[(250.0, 50.0), (300.0, 55.0), (400.0, 55.0), (500.0, 70.0), (600.0, 85.0), (700.0, 95.0), (800.0, 105.0), (900.0, 110.0), (1000.0, 125.0), (1250.0, 154.0), (1500.0, 187.0)], dn),
            Materiaal::Gres => (dn / 12.0 + 10.0).round(),
        }
    }

    pub fn binnen(self, dn: f64) -> f64 {
        if self.nominal_outside() { dn - 2.0 * self.wand(dn) } else { dn }
    }

    pub fn buiten(self, dn: f64) -> f64 {
        if self.nominal_outside() { dn } else { dn + 2.0 * self.wand(dn) }
    }

    pub fn ruwheid(self) -> f64 {
        match self {
            Materiaal::Pvc | Materiaal::Pp | Materiaal::Pe => 0.4,
            Materiaal::Gres => 0.5,
            Materiaal::Beton => 3.0,
        }
    }
}

fn table(t: &[(f64, f64)], x: f64) -> Option<f64> {
    t.iter().find(|(k, _)| (k - x).abs() < 0.5).map(|(_, v)| *v)
}

fn interpolate(t: &[(f64, f64)], x: f64) -> f64 {
    let (first, last) = (t[0], t[t.len() - 1]);
    if x <= first.0 {
        return (first.1 * x / first.0).round();
    }
    if x >= last.0 {
        return (last.1 * x / last.0).round();
    }
    for w in t.windows(2) {
        if x <= w[1].0 {
            return (w[0].1 + (w[1].1 - w[0].1) * (x - w[0].0) / (w[1].0 - w[0].0)).round();
        }
    }
    last.1
}

pub fn standaard_materiaal(dn: f64) -> Materiaal {
    if dn <= 630.0 { Materiaal::Pvc } else { Materiaal::Beton }
}

const SYMBOL_WITHOUT_SIZE: [f64; 2] = [1000.0, 0.0];

fn maat_text([breadth, length]: [f64; 2]) -> String {
    if length > 0.0 { format!("{breadth:.0}x{length:.0}") } else { format!("{breadth:.0}") }
}

pub(crate) const GROUND_REPLACED_RECORD: &str = "maaiveld_vervangen";
pub(crate) const PIPE_NUMBER: &str = "volgnummer";
pub(crate) const EXISTING_BY_STATUS_RECORD: &str = "bestaand_door_status";
pub(crate) const STANDS_FOR: &str = "staat_voor_bron";
const KEPT_END_IS_MEASURED: &str = "bob_naar_gemeten";

type ObjectId = (uuid::Uuid, Option<String>);

#[derive(Clone, Debug, PartialEq)]
pub struct Put {
    pub naam: String,
    pub xy: Metric,
    pub maaiveld: Option<f64>,
    pub maaiveld_schatting_m: Option<f64>,
    pub maaiveld_vast: bool,
    existing_by_status: bool,
    layer_status: Option<nlcs::Status>,
    pub maaiveld_referentie: HeightReference,
    pub bob_vast: Option<f64>,
    pub maat: Option<[f64; 2]>,
    pub stelsel: Stelsel,
    pub bestaand: bool,
    pub stelsel_iri: Option<String>,
    pub bron_naam: Option<String>,
    identity: Option<ObjectId>,
    ground_names: BTreeSet<String>,
    ground_area: Option<super::ProjectArea>,
}

impl Put {
    pub fn new(naam: String, xy: Metric, stelsel: Stelsel, maat: Option<[f64; 2]>) -> Put {
        Put { naam, xy, maaiveld: None, maaiveld_schatting_m: None, maaiveld_vast: false, existing_by_status: false, layer_status: None, maaiveld_referentie: HeightReference::default(), bob_vast: None, maat, stelsel, bestaand: false, stelsel_iri: None, bron_naam: None, identity: None, ground_names: BTreeSet::new(), ground_area: None }
    }

    fn count_as_existing(&mut self) {
        (self.bestaand, self.existing_by_status) = (true, true);
    }

    fn marked_for_removal(&self) -> bool {
        self.layer_status == Some(nlcs::Status::V)
    }

    fn ground_was_not_measured(&self) -> bool {
        self.bestaand && !self.maaiveld_vast
    }

    fn ground_label(&self, z: f64) -> String {
        let value = nap(z, 2);
        if self.maaiveld_schatting_m.is_some() { format!("≈{value}") } else { value }
    }

    pub(super) fn direct_ground(&self) -> Option<f64> {
        self.maaiveld.filter(|_| self.maaiveld_schatting_m.is_none())
    }

    pub(super) fn delivered_ground(&self) -> Option<f64> {
        self.direct_ground().filter(|_| !self.ground_was_not_measured())
    }

    pub fn gwsw_naam(&self) -> &str {
        gwsw_naam(&self.naam, self.bron_naam.as_deref())
    }

    fn symbol(&self) -> [f64; 2] {
        self.maat.unwrap_or(SYMBOL_WITHOUT_SIZE)
    }

    pub fn straal(&self) -> f64 {
        let [breadth, length] = self.symbol();
        breadth.max(length) / 2000.0
    }

    pub fn maat_text(&self) -> String {
        self.maat.map_or_else(|| gwsw::told(gwsw::SIZE_NOT_GIVEN).to_string(), maat_text)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leiding {
    number: Option<usize>,
    pub van: usize,
    pub naar: usize,
    pub bends: Vec<Metric>,
    pub dn: f64,
    pub vorm: Option<Vorm>,
    pub materiaal: Materiaal,
    pub stelsel: Stelsel,
    pub soort: Option<String>,
    pub bob_van: Option<f64>,
    pub bob_naar: Option<f64>,
    pub dekking_min: f64,
    pub verhang_min: f64,
    pub bestaand: bool,
    existing_by_status: bool,
    layer_status: Option<nlcs::Status>,
    pub bob_referentie: HeightReference,
    pub grond: Vec<(f64, f64)>,
    pub grond_onvolledig: bool,
    pub grond_delen: Option<usize>,
    pub opgeslagen_dekking: Option<f64>,
    pub stelsel_iri: Option<String>,
    pub bob_geschat: [bool; 2],
    pub bob_gegeven: [Option<f64>; 2],
    pub turned: bool,
    keeps_its_end: bool,
    pub drawn: Option<Drawn>,
    ground_names: BTreeSet<String>,
    source: Option<uuid::Uuid>,
    stands_for: BTreeSet<uuid::Uuid>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vorm {
    pub soort: String,
    pub hoogte: Option<f64>,
}

impl Vorm {
    const KNOWN: [(&str, &str, &str, &str); 10] = [
        ("eivormig", "eivormig", "egg-shaped", "EIV"),
        ("eivormigomgekeerd", "omgekeerd eivormig", "inverted egg", "EIG"),
        ("rechthoekig", "rechthoekig", "rectangular", "RHK"),
        ("heul", "heul", "arch-shaped", "HEU"),
        ("muil", "muil", "mouth-shaped", "MVR"),
        ("ovaal", "ovaal", "oval", "OVA"),
        ("trapezium", "trapezium", "trapezoidal", "TPZ"),
        ("uvorm", "U-vorm", "U-shaped", "UVR"),
        ("rondmetbinnendiam", "rond, binnenmaat", "round, inner size", ""),
        ("anders", "andere vorm", "other shape", ""),
    ];
    const ROUND_IN_THE_WORDS_OF_A_SOURCE: [&str; 2] = ["rondmetmateriaal", "rondebuis"];

    pub fn unless_round(soort: &str, breedte: f64, hoogte: Option<f64>) -> Option<Vorm> {
        let soort: String = gwsw::term_of(soort).chars().filter(|c| c.is_alphanumeric() || *c == '-').collect();
        let hoogte = hoogte.filter(|h| *h > 0.0);
        let round_if_as_high_as_wide = soort.is_empty() || Vorm::ROUND_IN_THE_WORDS_OF_A_SOURCE.iter().any(|term| soort.eq_ignore_ascii_case(term));
        let round = soort.eq_ignore_ascii_case("rond") || round_if_as_high_as_wide && hoogte.is_none_or(|h| (h - breedte).abs() < 0.5);
        (!round).then_some(Vorm { soort, hoogte })
    }

    fn of_entity(e: &EntityType, breedte: f64, key: &str) -> Option<Vorm> {
        Vorm::unless_round(&data_value(e, key).unwrap_or_default(), breedte, num(e, "hoogte_leiding"))
    }

    fn known(&self) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
        let word = self.soort.to_ascii_lowercase().replace('-', "");
        Vorm::KNOWN.iter().find(|(known, ..)| *known == word)
    }

    pub fn told(&self) -> &str {
        match self.known() {
            Some((_, nl, en, _)) => tr(nl, en),
            None if self.soort.is_empty() => tr("vorm niet opgegeven", "shape not given"),
            None => &self.soort,
        }
    }

    pub fn hydx(&self) -> &'static str {
        self.known().map_or("", |(.., code)| code)
    }

    fn area_and_perimeter(&self, breedte: f64) -> Option<(f64, f64)> {
        let hoogte = self.hoogte?;
        match self.hydx() {
            "RHK" => Some((breedte * hoogte, 2.0 * (breedte + hoogte))),
            "EIV" | "EIG" if (hoogte / breedte - 1.5).abs() < 0.03 => Some((0.7657 * breedte * hoogte, 2.6433 * hoogte)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    bobs: (f64, f64),
    length: f64,
    cover: Option<[Option<f64>; 3]>,
    ground_parts: Option<usize>,
    supply: Option<f64>,
    on_same_ground: bool,
    least_cover_now: Option<f64>,
    named: bool,
    lay_again: bool,
}

impl Drawn {
    fn new(bobs: (f64, f64), length: f64) -> Drawn {
        Drawn { bobs, length, cover: None, ground_parts: None, supply: None, on_same_ground: false, least_cover_now: None, named: false, lay_again: false }
    }
}

pub fn round_as_drawn_now(fields: &mut BTreeMap<String, String>) {
    let of = |key: &str| fields.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let number = |key: &str| of(key).and_then(decimal);
    let (Some("leiding"), Some(_), Some(word), Some(dn)) = (of("rol"), of("riool"), of("vorm"), number("diameter")) else { return };
    let Some(material) = of("materiaal").and_then(Materiaal::parse).filter(|_| Vorm::unless_round(word, dn, number("hoogte_leiding")).is_none()) else { return };
    fields.remove("vorm");
    fields.remove("hoogte_leiding");
    fields.insert("binnendiameter".into(), format!("{:.1}", material.binnen(dn)));
}

fn ground_parts(length: f64, step: f64) -> usize {
    ((length / step.max(0.1)).ceil() as usize).clamp(1, 400)
}

impl Leiding {
    pub fn gwsw_soort(&self) -> &str {
        self.soort.as_deref().unwrap_or(self.stelsel.gwsw_leiding())
    }

    pub fn nlcs_object(&self) -> String {
        leiding_object(self.gwsw_soort(), self.stelsel, self.materiaal, self.dn, self.vorm.as_ref())
    }

    fn keep_source_kind(&mut self, kind: &str) {
        self.soort = Some(kind).filter(|k| !k.is_empty() && *k != self.stelsel.gwsw_leiding()).map(str::to_string);
    }

    fn sources(&self) -> BTreeSet<uuid::Uuid> {
        self.stands_for.iter().copied().chain(self.source).collect()
    }

    fn turn(&mut self) {
        std::mem::swap(&mut self.van, &mut self.naar);
        self.bends.reverse();
        std::mem::swap(&mut self.bob_van, &mut self.bob_naar);
        self.bob_geschat.reverse();
        self.turned = !self.turned;
    }

    fn as_in_the_source(mut self) -> Leiding {
        if self.turned {
            self.turn();
        }
        self
    }

    fn rises(&self) -> bool {
        !self.stelsel.flows_under_pressure() && self.bobs().is_some_and(|(van, naar)| naar > van + 1e-3)
    }

    fn rises_above_its_own_top(&self) -> bool {
        self.bobs().is_some_and(|(van, naar)| naar > van + self.d())
    }

    fn give_system(&mut self, s: Stelsel) {
        self.stelsel = s;
        self.soort = self.soort.take().filter(|kind| gwsw::system(kind, "").is_none());
    }

    pub fn new(van: usize, naar: usize, dn: f64, materiaal: Materiaal, stelsel: Stelsel) -> Leiding {
        Leiding { number: None, van, naar, bends: Vec::new(), dn, vorm: None, materiaal, stelsel, soort: None, bob_van: None, bob_naar: None, dekking_min: DEKKING, verhang_min: min_verhang(dn), bestaand: false, existing_by_status: false, layer_status: None, bob_referentie: HeightReference::default(), grond: Vec::new(), grond_onvolledig: false, grond_delen: None, opgeslagen_dekking: None, stelsel_iri: None, bob_geschat: [false; 2], bob_gegeven: [None; 2], turned: false, keeps_its_end: false, drawn: None, ground_names: BTreeSet::new(), source: None, stands_for: BTreeSet::new() }
    }

    pub fn d(&self) -> f64 {
        self.vorm.as_ref().map_or(self.materiaal.binnen(self.dn), |v| v.hoogte.unwrap_or(self.dn)) / 1000.0
    }

    fn full_flow(&self, slope: f64, k: f64) -> Option<(f64, f64)> {
        let (area, perimeter) = match &self.vorm {
            Some(vorm) => vorm.area_and_perimeter(self.dn).map(|(area, perimeter)| (area / 1e6, perimeter / 1e3))?,
            None => (std::f64::consts::PI * self.d() * self.d() / 4.0, std::f64::consts::PI * self.d()),
        };
        let velocity = snelheid_vol(4.0 * area / perimeter, slope, k);
        Some((velocity, velocity * area * 1000.0))
    }

    pub fn t(&self) -> f64 {
        self.materiaal.wand(self.dn) / 1000.0
    }

    pub fn hoogte(&self) -> f64 {
        self.d() + self.t()
    }

    pub fn bobs(&self) -> Option<(f64, f64)> {
        self.bob_van.zip(self.bob_naar)
    }

    fn count_as_existing(&mut self, start_given: bool) {
        let end_is_measured = self.keeps_its_end && !self.bob_geschat[1];
        (self.bestaand, self.existing_by_status) = (true, !start_given && !end_is_measured);
        self.bob_geschat = [!start_given, !end_is_measured];
    }

    pub fn estimated(&self) -> [bool; 2] {
        self.bob_geschat.map(|estimated| self.bestaand && estimated)
    }

    fn told_levels(&self) -> [String; 2] {
        let [start_estimated, end_estimated] = self.estimated();
        [(self.bob_van, start_estimated), (self.bob_naar, end_estimated)].map(|(z, estimated)| if estimated && z.is_some() { format!("≈{}", known_level(z)) } else { known_level(z) })
    }

    fn drawn_as_existing(&self) -> bool {
        self.bestaand && self.existing_by_status
    }

    fn marked_for_removal(&self) -> bool {
        self.layer_status == Some(nlcs::Status::V)
    }

    fn keeps_its_inverts(&self) -> bool {
        self.bestaand || self.stelsel.flows_under_pressure() && self.bobs().is_some()
    }

    pub fn bob_at(&self, x: f64, len: f64) -> Option<f64> {
        let (van, naar) = self.bobs()?;
        Some(if len <= 0.0 { van } else { van + (naar - van) * (x / len).clamp(0.0, 1.0) })
    }

    pub fn label(&self) -> String {
        match &self.vorm {
            Some(vorm) => format!("{} {:.0}×{} {}", self.materiaal.label(), self.dn, vorm.hoogte.map_or("?".into(), |h| format!("{h:.0}")), vorm.told()),
            None => format!("{} Ø{:.0}", self.materiaal.label(), self.dn),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    pub naam: String,
    pub putten: Vec<Put>,
    pub leidingen: Vec<Leiding>,
    pub references: HeightReferences,
}

fn near(ground: &mut dyn FnMut(Metric) -> Option<f64>, p: Metric) -> Vec<(Metric, f64)> {
    for r in [0.5, 1.0, 2.0, 3.0] {
        let found: Vec<_> = (0..8).filter_map(|i| {
            let a = i as f64 * std::f64::consts::FRAC_PI_4;
            let xy = p.moved(r * a.cos(), r * a.sin());
            ground(xy).map(|z| (xy, z))
        }).collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

fn joins_unknown(pipe: &str, manhole: &str) -> String {
    t!(
        "leiding {} sluit in put {} aan op een bestaande leiding zonder BOB: of het water verder kan is niet te controleren",
        "pipe {} joins an existing pipe without an invert in manhole {}: whether the water can flow on cannot be checked",
        pipe,
        manhole
    )
}

fn laid_under(highest: f64, limits: &[(f64, f64)], least: f64) -> (f64, f64) {
    let touching = |slope: f64| limits.iter().map(|(x, z)| (z + slope * x, *x)).fold((highest, 0.0), |low, at| if at.0 < low.0 { at } else { low });
    let digs_more_downstream = |slope: f64| {
        let (start, touch) = touching(slope);
        limits.iter().map(|(x, z)| (z + slope * x - start) * (x - touch)).sum::<f64>() >= 0.0
    };
    let steepest = limits.iter().filter(|(x, _)| *x > 1e-6).map(|(x, z)| (highest - z) / x).fold(least, f64::max);
    let (mut flat, mut steep) = (least, if digs_more_downstream(least) { least } else { steepest });
    for _ in 0..60 {
        let middle = (flat + steep) / 2.0;
        if digs_more_downstream(middle) { steep = middle } else { flat = middle }
    }
    (touching(steep).0, steep)
}

const SAME_LEVEL_M: f64 = 0.002;
const MANHOLE_TURNS_THE_PIPE: f64 = std::f64::consts::FRAC_PI_4;

fn same(then: Option<f64>, now: Option<f64>, within: f64) -> bool {
    match (then, now) {
        (Some(then), Some(now)) => (then - now).abs() <= within,
        (then, now) => then.is_none() && now.is_none(),
    }
}

struct Flow {
    carries: Vec<Vec<Stelsel>>,
    from: Vec<Vec<usize>>,
}

impl Flow {
    fn draining_through(&self, pipe: usize) -> Vec<usize> {
        let mut seen = vec![false; self.from.len()];
        seen[pipe] = true;
        let mut found = vec![pipe];
        let mut next = 0;
        while let Some(&i) = found.get(next) {
            found.extend(self.from[i].iter().filter(|j| !std::mem::replace(&mut seen[**j], true)));
            next += 1;
        }
        found
    }
}

pub struct Share {
    pub of_pipe: Vec<f64>,
    pub splits_at: BTreeSet<usize>,
}

impl Net {
    fn route(&self, i: usize) -> Route {
        let l = &self.leidingen[i];
        Route::through(self.putten[l.van].xy, &l.bends, self.putten[l.naar].xy)
    }

    pub fn lengte(&self, i: usize) -> f64 {
        self.route(i).length()
    }

    fn places_along(&self, i: usize, parts: usize) -> Vec<Metric> {
        let route = self.route(i);
        let len = route.length();
        (0..=parts).map(|q| route.at(len * q as f64 / parts as f64)).collect()
    }

    pub fn verhang(&self, i: usize) -> Option<f64> {
        let len = self.lengte(i);
        self.leidingen[i].bobs().map(|(van, naar)| if len <= 0.0 { 0.0 } else { (van - naar) / len })
    }

    fn verhang_told(&self, i: usize) -> String {
        match self.verhang(i) {
            Some(s) if s < -1e-9 && self.leidingen[i].stelsel.flows_under_pressure() => t!("{} stijgend", "{} rising", verhang_text(-s)),
            s => known_slope(s),
        }
    }

    fn zonder_bob(&self) -> usize {
        self.leidingen.iter().filter(|l| l.bobs().is_none()).count()
    }

    fn pipe_numbers(&self) -> Vec<usize> {
        let mut last = self.leidingen.iter().filter_map(|l| l.number).max().unwrap_or(0);
        let mut used = HashSet::new();
        self.leidingen.iter().map(|l| l.number.filter(|&n| used.insert(n)).unwrap_or_else(|| {
            last += 1;
            last
        })).collect()
    }

    pub fn naam_leiding(&self, i: usize) -> String {
        let l = &self.leidingen[i];
        format!("{}-{}", self.putten[l.van].naam, self.putten[l.naar].naam)
    }

    pub fn stelsel(&self) -> Stelsel {
        let mut n: HashMap<Stelsel, usize> = HashMap::new();
        for l in &self.leidingen {
            *n.entry(l.stelsel).or_default() += 1;
        }
        n.into_iter().max_by_key(|(s, c)| (*c, std::cmp::Reverse(*s))).map(|(s, _)| s).or(self.putten.first().map(|p| p.stelsel)).unwrap_or(Stelsel::Dwa)
    }

    fn manholes_following(&self, pipes: &[usize], system: Stelsel) -> HashSet<usize> {
        let mut ends: HashSet<_> = pipes.iter().map(|&i| &self.leidingen[i])
            .filter(|l| !l.marked_for_removal()).flat_map(|l| [l.van, l.naar]).collect();
        for l in &self.leidingen {
            if !l.marked_for_removal() && l.stelsel != system {
                ends.remove(&l.van);
                ends.remove(&l.naar);
            }
        }
        ends
    }

    pub fn incoming(&self, put: usize) -> impl Iterator<Item = usize> + '_ {
        self.leidingen.iter().enumerate().filter(move |(_, l)| l.naar == put).map(|(i, _)| i)
    }

    pub fn outgoing(&self, put: usize) -> impl Iterator<Item = usize> + '_ {
        self.leidingen.iter().enumerate().filter(move |(_, l)| l.van == put).map(|(i, _)| i)
    }

    fn incoming_by_gravity(&self, put: usize) -> impl Iterator<Item = usize> + '_ {
        self.incoming(put).filter(|i| !self.leidingen[*i].stelsel.flows_under_pressure())
    }

    pub fn bob_laagst(&self, put: usize) -> Option<f64> {
        self.leidingen.iter().filter(|l| l.van == put || l.naar == put).filter_map(|l| if l.van == put { l.bob_van } else { l.bob_naar }).reduce(f64::min)
    }

    pub fn bob_laagst_is_estimate(&self, put: usize) -> bool {
        let ends = |l: &Leiding| [(l.van, l.bob_van, l.estimated()[0]), (l.naar, l.bob_naar, l.estimated()[1])];
        let lowest = |also_estimates: bool| self.leidingen.iter().flat_map(ends).filter(|(p, _, estimated)| *p == put && (also_estimates || !estimated)).filter_map(|(_, z, _)| z).reduce(f64::min);
        lowest(true) != lowest(false)
    }

    fn give_status(&mut self, status: nlcs::Status, pipe: Option<usize>, manhole: Option<usize>) -> Result<Vec<String>, String> {
        use nlcs::Status::{B, N, T, V};
        let scope = match (pipe, manhole) {
            (Some(i), None) => t!("leiding {}", "pipe {}", self.naam_leiding(i)),
            (None, Some(i)) => t!("put {}", "manhole {}", self.putten[i].naam),
            (None, None) => tr("hele riool", "whole sewer").into(),
            _ => return Err(tr("Geef voor STATUS= één LEIDING= of één PUTNR=.", "For STATUS= specify either one LEIDING= or one PUTNR=.").into()),
        };
        let mut pipes = 0;
        let mut manholes = 0;
        let mut protected = 0;
        let mut became_existing = false;
        for i in 0..self.leidingen.len() {
            if manhole.is_none() && pipe.is_none_or(|j| i == j) {
                let given = status == B && self.start_was_given(i);
                let l = &mut self.leidingen[i];
                match status {
                    B if !l.bestaand => {
                        l.count_as_existing(given);
                        became_existing = true;
                    }
                    N if l.drawn_as_existing() => {
                        l.bestaand = false;
                        l.existing_by_status = false;
                        l.bob_geschat = [false; 2];
                    }
                    _ => {}
                }
                if l.bestaand && matches!(status, N | T) {
                    protected += 1;
                } else {
                    l.layer_status = Some(status);
                    pipes += 1;
                }
            }
        }
        let beside_existing: HashSet<usize> = self.leidingen.iter().filter(|l| l.bestaand).flat_map(|l| [l.van, l.naar]).collect();
        for (i, p) in self.putten.iter_mut().enumerate() {
            if pipe.is_some() || manhole.is_some_and(|j| i != j) {
                continue;
            }
            match status {
                B if !p.bestaand => {
                    p.count_as_existing();
                    became_existing = true;
                }
                N if p.existing_by_status && !beside_existing.contains(&i) => {
                    p.bestaand = false;
                    p.existing_by_status = false;
                }
                _ => {}
            }
            if p.bestaand && matches!(status, N | T) {
                protected += 1;
            } else {
                p.layer_status = Some(status);
                manholes += 1;
            }
        }
        if pipes + manholes == 0 {
            return Err(t!(
                "{}: {} is bestaand. Gebruik STATUS=V voor verwijderen of STATUS=B voor behouden.",
                "{}: {} is existing. Use STATUS=V to mark for removal or STATUS=B to keep it.", self.naam, scope
            ));
        }
        let mut changes = vec![format!("{}: {}", scope, status.label())];
        if pipe.is_none() && manhole.is_none() {
            changes.push(t!("leidingen: {}, putten: {}", "pipes: {}, manholes: {}", pipes, manholes));
        }
        if status == V && pipe.is_none() && manhole.is_none() && self.leidingen.iter().any(|l| l.bestaand) {
            changes.push(tr("bestaande leidingen behouden hun BOB", "existing pipes keep their inverts").into());
        }
        if became_existing {
            changes.push(tr("berekende hoogten tellen nu als schattingen", "calculated levels now count as estimates").into());
        }
        if protected > 0 {
            changes.push(t!("{} bestaande objecten blijven ongewijzigd", "{} existing objects stay unchanged", protected));
        }
        Ok(changes)
    }

    fn start_was_given(&self, i: usize) -> bool {
        let van = self.leidingen[i].van;
        self.putten[van].bob_vast.is_some() && self.outgoing(van).filter(|k| !self.leidingen[*k].stelsel.flows_under_pressure()).count() == 1
    }

    pub fn volgorde(&self) -> Result<Vec<usize>, String> {
        let design: Vec<usize> = (0..self.leidingen.len()).filter(|i| !self.leidingen[*i].keeps_its_inverts()).collect();
        let mut waiting: HashMap<usize, usize> = HashMap::new();
        for &i in &design {
            let n = self.incoming(self.leidingen[i].van).filter(|j| !self.leidingen[*j].keeps_its_inverts()).count();
            waiting.insert(i, n);
        }
        let mut ready: Vec<usize> = design.iter().copied().filter(|i| waiting[i] == 0).collect();
        ready.reverse();
        let mut out = Vec::with_capacity(design.len());
        while let Some(i) = ready.pop() {
            out.push(i);
            let down = self.leidingen[i].naar;
            let mut next: Vec<usize> = self.outgoing(down).filter(|j| !self.leidingen[*j].keeps_its_inverts()).collect();
            next.reverse();
            for j in next {
                let w = waiting.get_mut(&j).unwrap();
                *w -= 1;
                if *w == 0 {
                    ready.push(j);
                }
            }
        }
        if out.len() < design.len() {
            return Err(tr("het riool loopt in een kring: geef de leidingen een stroomrichting zonder lus", "the sewer runs in a loop: give the pipes a flow direction without a cycle").into());
        }
        Ok(out)
    }

    fn ground_along(&self, i: usize, parts: usize, ground: &mut dyn FnMut(Metric) -> Option<f64>) -> (Vec<(f64, f64)>, Option<f64>) {
        let (from, to) = (&self.putten[self.leidingen[i].van], &self.putten[self.leidingen[i].naar]);
        let route = self.route(i);
        let len = route.length();
        let mut samples = Vec::with_capacity(parts + 1);
        let mut first_gap = None;
        for j in 0..=parts {
            let t = j as f64 / parts as f64;
            let z = if j == 0 {
                from.direct_ground()
            } else if j == parts {
                to.direct_ground()
            } else {
                ground(route.at(len * t))
            };
            match z {
                Some(z) => samples.push((len * j as f64 / parts as f64, z)),
                None => _ = first_gap.get_or_insert(len * t),
            }
        }
        (samples, first_gap)
    }

    fn on_drawn_ground(&self, i: usize, parts: usize, samples: &[(f64, f64)], ground: &mut dyn FnMut(Metric) -> Option<f64>) -> (bool, Option<f64>) {
        let l = &self.leidingen[i];
        let cover_now = self.cover_at_ends_and_least(i, samples);
        let Some((then, laid_parts)) = l.drawn.as_ref().and_then(|d| Some((d.cover?, d.ground_parts))) else {
            return (cover_now[2].is_none_or(|least| least >= l.dekking_min - SAME_GROUND_M), cover_now[2]);
        };
        let default_parts = ground_parts(self.lengte(i), super::CivielOptions::default().step);
        let laid_over = laid_parts.map_or_else(|| vec![parts, default_parts], |n| vec![n]);
        let mut cover_over = |n: usize| if n == parts { cover_now } else { self.cover_at_ends_and_least(i, &self.ground_along(i, n, ground).0) };
        let covers: Vec<[Option<f64>; 3]> = laid_over.into_iter().map(&mut cover_over).collect();
        let on_same_ground = covers.iter().any(|now| then.into_iter().zip(*now).all(|(then, now)| same(then, now, SAME_GROUND_M)));
        (on_same_ground, covers.into_iter().chain([cover_now, cover_over(default_parts)]).filter_map(|c| c[2]).reduce(f64::min))
    }

    pub fn sample_ground(&mut self, ground: &mut dyn FnMut(Metric) -> Option<f64>, step: f64) -> Vec<Bevinding> {
        let mut findings = Vec::new();
        let mut rings = vec![Vec::new(); self.putten.len()];
        for (p, samples) in self.putten.iter_mut().zip(&mut rings) {
            p.maaiveld_schatting_m = None;
            if !p.maaiveld_vast {
                p.maaiveld = ground(p.xy).or_else(|| {
                    *samples = near(ground, p.xy);
                    p.maaiveld_schatting_m = Some(p.xy.distance(samples.first()?.0));
                    Some(samples.iter().map(|(_, z)| z).sum::<f64>() / samples.len() as f64)
                });
            }
        }
        for i in 0..self.leidingen.len() {
            let route = self.route(i);
            let n = ground_parts(route.length(), step);
            let (g, first_gap) = self.ground_along(i, n, ground);
            let compared = self.on_drawn_ground(i, n, &g, ground);
            if let Some(drawn) = &mut self.leidingen[i].drawn {
                (drawn.on_same_ground, drawn.least_cover_now) = compared;
            }
            if let Some(x) = first_gap {
                let name = self.naam_leiding(i);
                findings.push(Bevinding {
                    soort: "dekking", ernst: "waarschuwing",
                    xy: route.at(x),
                    tekst: t!(
                        "leiding {}: dekking op {} van {} punten onbekend door ontbrekend maaiveld",
                        "pipe {}: cover unknown at {} of {} samples because ground levels are missing",
                        name, n + 1 - g.len(), n + 1
                    ),
                    object: name,
                    kort: tr("dekking onbekend", "cover unknown").into(),
                });
            }
            self.leidingen[i].grond = g;
            self.leidingen[i].grond_onvolledig = first_gap.is_some();
            self.leidingen[i].grond_delen = Some(n);
            self.leidingen[i].opgeslagen_dekking = None;
        }
        for k in 0..self.putten.len() {
            if self.putten[k].maaiveld.is_some() || self.putten[k].maaiveld_vast {
                continue;
            }
            let mut best: Option<(f64, f64)> = None;
            for (i, l) in self.leidingen.iter().enumerate() {
                let (end, other) = if l.van == k { (0.0, l.naar) } else if l.naar == k { (self.lengte(i), l.van) } else { continue };
                let on_pipe = l.grond.iter().map(|(x, z)| ((x - end).abs(), *z));
                let nearby = rings[other].iter().map(|(xy, z)| (self.putten[k].xy.distance(*xy), *z));
                for (d, z) in on_pipe.chain(nearby) {
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, z));
                    }
                }
            }
            if let Some((d, z)) = best {
                self.putten[k].maaiveld = Some(z);
                self.putten[k].maaiveld_schatting_m = Some(d);
            }
        }
        for p in &self.putten {
            let Some(d) = p.maaiveld_schatting_m else { continue };
            findings.push(Bevinding {
                soort: "maaiveld", ernst: "waarschuwing", object: p.naam.clone(), xy: p.xy,
                tekst: t!("maaiveld van put {} geschat uit het maaiveld op {} m", "ground level of manhole {} estimated from the ground {} m away", p.naam, dec(d, 1)),
                kort: tr("geschat maaiveld", "estimated ground").into(),
            });
        }
        findings
    }

    fn ground_names(&self) -> BTreeSet<String> {
        self.putten.iter().map(|p| &p.ground_names).chain(self.leidingen.iter().map(|l| &l.ground_names)).flatten().cloned().collect()
    }

    fn lies_on(&self, ground: &mut dyn FnMut(Metric) -> Option<f64>) -> bool {
        let mut now = self.clone();
        now.sample_ground(ground, super::as_chosen().step.max(0.5));
        let same_levels = self.putten.iter().zip(&now.putten).all(|(then, now)| then.maaiveld_vast || same(then.direct_ground(), now.direct_ground(), SAME_GROUND_M));
        same_levels && now.leidingen.iter().filter_map(|l| l.drawn.as_ref()).all(|d| d.cover.is_none() || d.on_same_ground)
    }

    fn lacks_ground(&self) -> bool {
        self.putten.iter().any(|p| p.direct_ground().is_none())
            || self.leidingen.iter().enumerate().any(|(i, l)| !l.keeps_its_inverts() && l.grond_onvolledig && self.given_levels(i).iter().any(Option::is_none))
    }

    fn fixed_start(&self, i: usize) -> Option<f64> {
        let l = &self.leidingen[i];
        if l.marked_for_removal() { l.bob_van } else { self.putten[l.van].bob_vast }
    }

    fn given_levels(&self, i: usize) -> [Option<f64>; 2] {
        let l = &self.leidingen[i];
        if l.keeps_its_end { [self.fixed_start(i), l.bob_naar] } else { l.bob_gegeven }
    }

    fn supply(&self, i: usize) -> Option<f64> {
        self.supply_from(i, false)
    }

    fn supply_from(&self, i: usize, marked_for_removal: bool) -> Option<f64> {
        let l = &self.leidingen[i];
        self.incoming_by_gravity(l.van)
            .filter(|&j| self.leidingen[j].marked_for_removal() == marked_for_removal)
            .filter_map(|j| {
                let p = &self.leidingen[j];
                Some(p.bob_naar? - (l.d() - p.d()).max(0.0))
            })
            .reduce(f64::min)
    }

    fn cover_at_ends_and_least(&self, i: usize, ground: &[(f64, f64)]) -> [Option<f64>; 3] {
        let cover = self.cover_under(i, ground);
        let at = |x: f64| cover.iter().find(|c| (c.0 - x).abs() < 1e-6).map(|c| c.1);
        [at(0.0), at(self.lengte(i)), cover.iter().map(|c| c.1).reduce(f64::min)]
    }

    fn stays_as_drawn(&self, i: usize) -> bool {
        let l = &self.leidingen[i];
        let Some(drawn) = l.drawn.as_ref().filter(|d| !d.lay_again) else { return false };
        if (drawn.length - self.lengte(i)).abs() > SAME_LEVEL_M {
            return false;
        }
        if l.marked_for_removal() {
            return true;
        }
        if !drawn.on_same_ground {
            return false;
        }
        let (start, supply) = (drawn.bobs.0, self.supply(i));
        let same_start = self.putten[l.van].bob_vast.is_none_or(|z| (z - start).abs() <= SAME_LEVEL_M);
        if supply.is_none() && self.incoming_by_gravity(l.van).any(|j| self.leidingen[j].marked_for_removal()) {
            return same_start;
        }
        let was_led_by_supply = drawn.supply.is_some_and(|z| z <= start + SAME_LEVEL_M);
        let still_flows_in = supply.is_none_or(|z| z >= start - SAME_LEVEL_M);
        let same_supply = same(drawn.supply, supply, SAME_LEVEL_M) || (still_flows_in && !was_led_by_supply);
        same_start && same_supply
    }

    fn replacement_advice(&self, opt: &super::CivielOptions) -> Option<String> {
        if !self.leidingen.iter().any(Leiding::marked_for_removal) {
            return None;
        }
        let candidates: Vec<_> = self.leidingen.iter().enumerate().filter_map(|(i, l)| {
            if l.marked_for_removal() || l.keeps_its_inverts() || l.keeps_its_end || self.fixed_start(i).is_some() {
                return None;
            }
            let start = l.bob_van?;
            let old = self.supply_from(i, true)?;
            ((old - start).abs() <= SAME_LEVEL_M && self.supply(i)? > start + SAME_LEVEL_M && self.stays_as_drawn(i)).then_some(i)
        }).collect();
        if candidates.is_empty() {
            return None;
        }
        let mut preview = self.clone();
        for &i in &candidates {
            preview.leidingen[i].drawn.as_mut()?.lay_again = true;
        }
        preview.bereken().ok()?;
        let numbers = self.pipe_numbers();
        let sewer = api::quoted(&self.naam);
        let step = api::Args::of_a_line(opt.typed.as_deref().unwrap_or_default()).str("STAP").map_or(String::new(), |v| format!(" STAP={v}"));
        let mut commands = Vec::new();
        let mut keep = Vec::new();
        for i in candidates {
            let l = &self.leidingen[i];
            let start = l.bob_van?;
            if preview.leidingen[i].bob_van? > start + SAME_LEVEL_M {
                let command = format!("CIV_SEWER_UPDATE RIOOL={sewer} LEIDING={}", numbers[i]);
                let name = api::quoted(&self.putten[l.van].naam);
                let affected: Vec<_> = self.outgoing(l.van).filter(|&j| {
                    let other = &self.leidingen[j];
                    !other.marked_for_removal() && !other.keeps_its_inverts() && other.bob_van.is_some_and(|z| (z - start).abs() > SAME_LEVEL_M)
                }).map(|j| numbers[j].to_string()).collect();
                if !affected.is_empty() {
                    keep.push(t!(
                        "De vaste BOB hoort bij put {} en verandert ook de begin-BOB van ontwerpleiding {}.",
                        "The fixed invert belongs to manhole {} and also changes the starting invert of design pipe {}.",
                        name, affected.join(", ")
                    ));
                }
                keep.push(format!("{command} PUTNR={name} BOB={start:.4}{step}"));
                commands.push(format!("{command}{step}"));
            }
        }
        if commands.is_empty() {
            return None;
        }
        let pipes: Vec<_> = (0..self.leidingen.len()).filter_map(|i| {
            let from = self.leidingen[i].bobs()?;
            let to = preview.leidingen[i].bobs()?;
            ((from.0 - to.0).abs().max((from.1 - to.1).abs()) > SAME_LEVEL_M).then(|| {
                Moved { pipe: self.naam_leiding(i), number: numbers[i], named: false, from, to }.describe()
            })
        }).collect();
        Some(t!(
            "In {} sluit de BOB nog aan op een te verwijderen leiding. De getekende hoogten zijn behouden.\nLage begin-BOB vastleggen per leiding\n{}\nOf opnieuw leggen. Na alle onderstaande opdrachten zouden deze hoogten veranderen.\n{}\n{}",
            "In {}, the starting invert still matches a pipe marked for removal. The drawn levels were kept.\nKeep the low starting invert for each pipe\n{}\nOr lay the pipes again. These levels would change after running all commands below.\n{}\n{}",
            self.naam, keep.join("\n"), pipes.join("\n"), commands.join("\n")
        ))
    }

    fn kept_with_too_little_cover(&self) -> Option<String> {
        let short: Vec<String> = self
            .volgorde()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| !self.leidingen[*i].marked_for_removal() && self.stays_as_drawn(*i))
            .filter_map(|i| {
                let l = &self.leidingen[i];
                let drawn = l.drawn.as_ref()?;
                let (then, now, enough) = (drawn.cover?[2]?, drawn.least_cover_now?, l.dekking_min - SAME_GROUND_M);
                (then >= enough && now < enough).then(|| t!("{} {} m (eis {} m)", "{} {} m (required {} m)", self.naam_leiding(i), dec(now, 2), dec(l.dekking_min, 2)))
            })
            .collect();
        (!short.is_empty()).then(|| {
            t!(
                "te weinig dekking boven leidingen die bleven liggen: {}; opnieuw leggen kan met LEIDING=<naam>",
                "too little cover above pipes that were kept as they lie: {}; lay one again with LEIDING=<name>",
                first_few(&short)
            )
        })
    }

    fn moved(&self) -> Vec<Moved> {
        self.pipe_numbers()
            .into_iter()
            .enumerate()
            .filter_map(|(i, number)| {
                let l = &self.leidingen[i];
                let drawn = l.drawn.as_ref()?;
                let saved = |(start, end)| (saved_level(start), saved_level(end));
                let (from, to) = (saved(drawn.bobs), saved(l.bobs()?));
                (from != to).then(|| Moved { pipe: self.naam_leiding(i), number, named: drawn.named, from, to })
            })
            .collect()
    }

    pub fn bereken(&mut self) -> Result<Vec<String>, String> {
        let mut warn = Vec::new();
        for i in self.volgorde()? {
            let len = self.lengte(i);
            let l = &self.leidingen[i];
            let (van, naar) = (l.van, l.naar);
            let name = self.naam_leiding(i);
            if len < 1e-3 {
                return Err(t!("leiding {} heeft geen lengte", "pipe {} has no length", name));
            }
            let h = l.hoogte();
            let lim: Vec<(f64, f64)> = l.grond.iter().map(|(x, g)| (*x, g - l.dekking_min - h)).collect();
            if self.incoming_by_gravity(van).any(|j| !self.leidingen[j].marked_for_removal() && self.leidingen[j].bob_naar.is_none()) {
                warn.push(joins_unknown(&name, &self.putten[van].naam));
            }
            let from_in = self.supply(i);
            let lim0 = lim.iter().find(|(x, _)| *x < 1e-6).map(|(_, v)| *v).or_else(|| lim.iter().map(|(_, v)| *v).reduce(f64::min));
            let start = lim0.or_else(|| [van, naar].iter().filter_map(|&p| self.putten[p].maaiveld)
                .reduce(f64::min).map(|z| z - l.dekking_min - h));
            let slope = l.verhang_min.max(0.0);
            let stays = self.stays_as_drawn(i);
            let [given_start, mut given_end] = if stays { [l.bob_van, l.bob_naar] } else { self.given_levels(i) };
            let fixed = self.fixed_start(i).filter(|_| !stays || !l.marked_for_removal()).filter(|v| given_start.is_none_or(|z| same(Some(z), Some(*v), SAME_LEVEL_M)));
            if let Some(v) = fixed {
                if let Some(c) = from_in {
                    if v > c + 1e-4 {
                        warn.push(t!("BOB {} in put {} ligt hoger dan de inkomende leiding ({})", "invert {} in manhole {} is above the incoming pipe ({})", nap(v, 2), self.putten[van].naam, nap(c, 2)));
                    }
                }
            }
            let led_to_kept_end = from_in.filter(|_| l.keeps_its_end && given_start.or(fixed).is_none());
            if let Some((c, end)) = led_to_kept_end.zip(given_end).filter(|(c, end)| c <= end) {
                warn.push(t!(
                    "leiding {} kan van de binnenkomende leiding ({}) niet aflopen naar haar eind ({}): dat eind is opnieuw bepaald",
                    "pipe {} cannot fall from the incoming pipe ({}) to its end ({}): that end was laid again",
                    name,
                    nap(c, 2),
                    nap(end, 2)
                ));
                given_end = None;
            }
            let laid_freely = start.into_iter().chain(from_in).reduce(f64::min).map(|highest| laid_under(highest, &lim, slope)).map(|(start, slope)| (start, start - slope * len));
            let (b, arrive) = match (given_start.or(fixed), given_end) {
                (Some(start), Some(end)) => (start, end),
                (None, Some(end)) => (led_to_kept_end.into_iter().fold(end + slope * len, f64::min), end),
                (Some(start), None) => {
                    let covered = lim.iter().filter(|(x, _)| *x > 1e-6).map(|(x, v)| (start - v) / x).fold(slope, f64::max);
                    let deep_enough = laid_freely.map_or(f64::INFINITY, |(_, end)| end).min(start - slope * len);
                    (start, deep_enough.max(start - covered * len))
                }
                (None, None) => laid_freely.ok_or_else(|| t!("geen maaiveld langs leiding {}: geef de put een maaiveld (MAAIVELD=) of een BOB", "no ground level along pipe {}: give the manhole a ground level (MAAIVELD=) or an invert level (BOB)", name))?,
            };
            let l = &mut self.leidingen[i];
            (l.bob_van, l.bob_naar) = (Some(b), Some(arrive));
            l.keeps_its_end &= given_end.is_some();
            let short_of_cover = lim.iter().map(|(x, v)| b + (arrive - b) * x / len - v).fold(0.0, f64::max);
            if let Some(v) = fixed.or(given_start.filter(|_| !stays)).filter(|_| short_of_cover > 1e-3) {
                warn.push(t!(
                    "met BOB {} in put {} krijgt leiding {} tot {} m te weinig dekking",
                    "with invert {} in manhole {}, pipe {} gets up to {} m too little cover",
                    nap(v, 2),
                    self.putten[van].naam,
                    name,
                    dec(short_of_cover, 2)
                ));
            }
            let onward: Vec<Option<f64>> = self.outgoing(naar).map(|k| &self.leidingen[k]).filter(|o| o.bestaand && !o.marked_for_removal() && !o.stelsel.flows_under_pressure()).map(|o| o.bob_van).collect();
            let arriving: Vec<Option<f64>> = self.incoming_by_gravity(naar).map(|k| &self.leidingen[k]).filter(|o| o.bestaand && !o.marked_for_removal()).map(|o| o.bob_naar).collect();
            let existing = match (onward.is_empty(), self.outgoing(naar).next()) {
                (false, _) => onward,
                (true, None) => arriving,
                (true, Some(_)) => Vec::new(),
            };
            if !existing.is_empty() {
                let bob = existing.into_iter().flatten().reduce(f64::min);
                match bob {
                    Some(bob) if arrive < bob - 1e-3 => warn.push(t!(
                        "leiding {} komt in put {} {} m onder de BOB van de bestaande leiding ({})",
                        "pipe {} arrives in manhole {} {} m below the invert of the existing pipe ({})",
                        name,
                        self.putten[naar].naam,
                        dec(bob - arrive, 2),
                        nap(bob, 2)
                    )),
                    Some(_) => {}
                    None => warn.push(joins_unknown(&name, &self.putten[naar].naam)),
                }
            }
        }
        warn.extend(self.kept_with_too_little_cover());
        Ok(warn)
    }

    pub fn dekking(&self, i: usize) -> Vec<(f64, f64)> {
        self.cover_under(i, &self.leidingen[i].grond)
    }

    fn cover_under(&self, i: usize, ground: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let len = self.lengte(i);
        let l = &self.leidingen[i];
        ground.iter().filter_map(|(x, g)| Some((*x, g - (l.bob_at(*x, len)? + l.hoogte())))).collect()
    }

    fn on_a_route(&self, rising: &BTreeSet<usize>, system: Stelsel) -> BTreeSet<usize> {
        let meets = |other: Stelsel| !system.is_given() || !other.is_given() || other.flows_under_pressure() || system.receives(other) || other.receives(system);
        let (mut arrives, mut leaves, mut pipes_at) = (vec![false; self.putten.len()], vec![false; self.putten.len()], vec![0; self.putten.len()]);
        for (i, l) in self.leidingen.iter().enumerate().filter(|(_, l)| meets(l.stelsel)) {
            pipes_at[l.van] += 1;
            pipes_at[l.naar] += 1;
            if !rising.contains(&i) {
                leaves[l.van] = true;
                arrives[l.naar] = true;
            }
        }
        let spread = |mut reached: Vec<bool>, ends: &dyn Fn(&Leiding) -> (usize, usize)| {
            let mut found = BTreeSet::new();
            loop {
                let next: Vec<(usize, usize)> = rising.iter().filter(|i| !found.contains(*i) && meets(self.leidingen[**i].stelsel)).map(|i| (*i, ends(&self.leidingen[*i]))).filter(|(_, (from, _))| reached[*from]).map(|(i, (_, to))| (i, to)).collect();
                if next.is_empty() {
                    break;
                }
                for (i, to) in next {
                    found.insert(i);
                    reached[to] |= !leaves[to];
                }
            }
            found
        };
        let stuck: Vec<bool> = arrives.iter().zip(&leaves).map(|(arrives, leaves)| *arrives && !leaves).collect();
        let from_above = spread(stuck.clone(), &|l| (l.van, l.naar));
        let to_below = spread(leaves.clone(), &|l| (l.naar, l.van));
        from_above.into_iter().filter(|i| to_below.contains(i) || (stuck[self.leidingen[*i].van] && pipes_at[self.leidingen[*i].naar] == 1)).collect()
    }

    fn turn_downhill(&mut self, rising: &BTreeSet<usize>) {
        let mut undecided = rising.clone();
        loop {
            let systems: BTreeSet<Stelsel> = undecided.iter().map(|i| self.leidingen[*i].stelsel).collect();
            let needed: BTreeSet<usize> = systems.into_iter().flat_map(|s| self.on_a_route(&undecided, s).into_iter().filter(|i| self.leidingen[*i].stelsel == s).collect::<Vec<_>>()).collect();
            let (kept, turned): (BTreeSet<usize>, BTreeSet<usize>) = undecided.iter().partition(|i| needed.contains(i) && !self.leidingen[**i].rises_above_its_own_top());
            if turned.is_empty() {
                break;
            }
            turned.iter().for_each(|i| self.leidingen[*i].turn());
            undecided = kept;
        }
    }

    fn inflow_length(&self, i: usize) -> f64 {
        if self.leidingen[i].stelsel.flows_under_pressure() { 0.0 } else { self.lengte(i) }
    }

    fn flow(&self) -> Flow {
        let (mut arriving, mut leaving) = (vec![Vec::new(); self.putten.len()], vec![Vec::new(); self.putten.len()]);
        for (i, l) in self.leidingen.iter().enumerate() {
            arriving[l.naar].push(i);
            leaving[l.van].push(i);
        }
        let by_gravity = |i: usize| self.leidingen[i].stelsel.flows_full_under_gravity();
        let under_pressure = |i: usize| self.leidingen[i].stelsel.flows_under_pressure();
        let taken_at = |put: usize, s: Stelsel| leaving[put].iter().any(|&i| by_gravity(i) && self.leidingen[i].stelsel.receives(s));
        let mut carries: Vec<Vec<Stelsel>> = self.leidingen.iter().map(|l| Some(l.stelsel).filter(|s| s.flows_full_under_gravity()).into_iter().collect()).collect();
        let mut takes_all = vec![false; self.leidingen.len()];
        loop {
            let mut to_pass_on: Vec<usize> = (0..self.leidingen.len()).collect();
            while let Some(j) = to_pass_on.pop() {
                let put = self.leidingen[j].naar;
                for &i in leaving[put].iter().filter(|i| !by_gravity(**i)) {
                    let new: Vec<Stelsel> = carries[j].iter().copied().filter(|s| !carries[i].contains(s) && (takes_all[i] || !taken_at(put, *s))).collect();
                    if !new.is_empty() {
                        carries[i].extend(new);
                        to_pass_on.push(i);
                    }
                }
            }
            let left_dry: Vec<usize> = (0..self.leidingen.len()).filter(|&i| under_pressure(i) && carries[i].is_empty() && !takes_all[i]).collect();
            if left_dry.is_empty() {
                break;
            }
            left_dry.into_iter().for_each(|i| takes_all[i] = true);
        }
        let runs_into = |j: usize, i: usize| {
            let (put, system) = (self.leidingen[i].van, self.leidingen[i].stelsel);
            match (carries[j].as_slice(), by_gravity(i)) {
                ([], true) => true,
                ([], false) => under_pressure(i) || !leaving[put].iter().any(|&other| by_gravity(other)),
                (carried, true) => carried.iter().any(|s| system.receives(*s)),
                (carried, false) => takes_all[i] || carried.iter().any(|s| !taken_at(put, *s)),
            }
        };
        let from = (0..self.leidingen.len()).map(|i| arriving[self.leidingen[i].van].iter().copied().filter(|&j| runs_into(j, i)).collect()).collect();
        Flow { carries, from }
    }

    pub fn aandeel(&self) -> Share {
        let flow = self.flow();
        let mut group: Vec<usize> = (0..Stelsel::ALL.len()).collect();
        for (carried, from) in flow.carries.iter().zip(&flow.from) {
            let joined: Vec<Stelsel> = carried.iter().chain(from.iter().flat_map(|j| &flow.carries[*j])).copied().collect();
            for pair in joined.windows(2) {
                let (keep, merge) = (group[pair[0] as usize], group[pair[1] as usize]);
                group.iter_mut().filter(|g| **g == merge).for_each(|g| *g = keep);
            }
        }
        let mut in_total = vec![vec![false; self.leidingen.len()]; Stelsel::ALL.len()];
        let mut total = vec![0.0; Stelsel::ALL.len()];
        let collected: Vec<Option<(f64, usize)>> = (0..self.leidingen.len())
            .map(|i| {
                let g = group[*flow.carries[i].first()? as usize];
                let draining = flow.draining_through(i);
                for &j in &draining {
                    if !std::mem::replace(&mut in_total[g][j], true) {
                        total[g] += self.inflow_length(j);
                    }
                }
                Some((draining.iter().map(|j| self.inflow_length(*j)).sum(), g))
            })
            .collect();
        let mut branches = vec![(0, false); self.leidingen.len()];
        for (i, from) in flow.from.iter().enumerate() {
            for &j in from {
                branches[j] = (branches[j].0 + 1, branches[j].1 || self.leidingen[i].stelsel.flows_full_under_gravity());
            }
        }
        Share {
            of_pipe: collected.into_iter().map(|c| c.map_or(0.0, |(length, g)| length / total[g].max(1e-9))).collect(),
            splits_at: branches.into_iter().zip(&self.leidingen).filter(|((n, checked), _)| *n > 1 && *checked).map(|(_, l)| l.naar).collect(),
        }
    }

    fn replaced_pipes(&self, include: impl Fn(&Leiding) -> bool) -> Vec<bool> {
        fn reachable(next: &[Vec<usize>], mut pending: Vec<usize>) -> Vec<bool> {
            let mut seen = vec![false; next.len()];
            while let Some(at) = pending.pop() {
                if !std::mem::replace(&mut seen[at], true) {
                    pending.extend_from_slice(&next[at]);
                }
            }
            seen
        }

        let mut removed = vec![Vec::new(); self.putten.len()];
        let mut upstream = vec![Vec::new(); self.putten.len()];
        let mut retained = vec![Vec::new(); self.putten.len()];
        let mut old = Vec::new();
        for (i, l) in self.leidingen.iter().enumerate().filter(|(_, l)| include(l)) {
            if l.layer_status == Some(nlcs::Status::V) {
                removed[l.van].push(l.naar);
                upstream[l.naar].push(l.van);
                old.push((i, l));
            } else {
                retained[l.van].push(l.naar);
            }
        }
        let mut replaced = vec![false; self.leidingen.len()];
        for start in 0..self.putten.len() {
            if removed[start].is_empty() || retained[start].is_empty() {
                continue;
            }
            let before = reachable(&removed, vec![start]);
            let after = reachable(&retained, vec![start]);
            let joins = (0..self.putten.len()).filter(|&p| p != start && before[p] && after[p]).collect();
            let rejoins = reachable(&upstream, joins);
            for &(i, l) in &old {
                replaced[i] |= before[l.van] && rejoins[l.naar];
            }
        }
        replaced
    }

    pub fn pad(&self, from: Option<usize>, to: Option<usize>) -> Result<Vec<usize>, String> {
        if self.leidingen.is_empty() {
            return Err(tr("het riool heeft geen leidingen", "the sewer has no pipes").into());
        }
        let replaced = self.replaced_pipes(|_| true);
        self.profile_path(from, to, &replaced).or_else(|why| {
            if (from.is_some() || to.is_some()) && replaced.contains(&true) {
                self.profile_path(from, to, &vec![false; self.leidingen.len()])
            } else {
                Err(why)
            }
        })
    }

    fn profile_path(&self, from: Option<usize>, to: Option<usize>, replaced: &[bool]) -> Result<Vec<usize>, String> {
        let mut best: Vec<_> = replaced.iter().map(|&skip| (if skip { f64::NEG_INFINITY } else { f64::NAN }, None)).collect();
        fn longest(net: &Net, i: usize, from: Option<usize>, best: &mut Vec<(f64, Option<usize>)>, depth: usize) -> f64 {
            if !best[i].0.is_nan() {
                return best[i].0;
            }
            best[i] = (f64::NEG_INFINITY, None);
            let l = &net.leidingen[i];
            let own = net.lengte(i);
            let start_ok = from.is_none_or(|f| f == l.van);
            let mut v = if start_ok { own } else { f64::NEG_INFINITY };
            let mut prev = None;
            if depth <= net.leidingen.len() && from != Some(l.van) {
                for j in net.incoming(l.van).collect::<Vec<_>>() {
                    let w = longest(net, j, from, best, depth + 1) + own;
                    if w > v {
                        v = w;
                        prev = Some(j);
                    }
                }
            }
            best[i] = (v, prev);
            v
        }
        let ends: Vec<usize> = match to {
            Some(t) => self.incoming(t).collect(),
            None => (0..self.leidingen.len()).collect(),
        };
        let mut end = None;
        let mut top = f64::NEG_INFINITY;
        for i in ends {
            let v = longest(self, i, from, &mut best, 0);
            if v > top {
                top = v;
                end = Some(i);
            }
        }
        let Some(mut i) = end.filter(|_| top.is_finite()) else {
            return Err(tr("geen doorgaande leidingen tussen die putten (let op de stroomrichting)", "no connected pipes between those manholes (mind the flow direction)").into());
        };
        let mut path = vec![i];
        while let Some(j) = best[i].1 {
            path.push(j);
            i = j;
        }
        path.reverse();
        Ok(path)
    }
}

pub fn snelheid_vol(d: f64, slope: f64, k: f64) -> f64 {
    if d <= 0.0 || slope <= 0.0 {
        return 0.0;
    }
    let r = (2.0 * G * d * slope).sqrt();
    -2.0 * (k / (3.71 * d) + 2.51 * NU / (d * r)).log10() * r
}

pub fn parse_verhang(s: &str) -> Result<f64, String> {
    let t = s.trim().replace(',', ".").replace('‰', "");
    if let Some((a, b)) = t.split_once(':') {
        let bad = || t!("geen verhang: '{}'", "not a slope: '{}'", s);
        let (a, b): (f64, f64) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
        if a <= 0.0 || b <= 0.0 {
            return Err(bad());
        }
        return Ok(a / b);
    }
    let v: f64 = t.trim().parse().map_err(|_| t!("geen verhang: '{}' (bijv. 1:250, 4 voor 4 ‰ of 0,004)", "not a slope: '{}' (e.g. 1:250, 4 for 4 ‰ or 0.004)", s))?;
    if v <= 0.0 {
        return Err(t!("verhang moet positief zijn: '{}'", "the slope must be positive: '{}'", s));
    }
    Ok(if v < 0.1 { v } else { v / 1000.0 })
}

fn unknown() -> String {
    tr("onbekend", "unknown").into()
}

fn known_level(z: Option<f64>) -> String {
    z.map_or_else(unknown, |z| nap(z, 2))
}

fn known_slope(s: Option<f64>) -> String {
    s.map_or_else(unknown, verhang_text)
}

pub fn verhang_text(s: f64) -> String {
    if s <= 1e-9 {
        return if s < -1e-9 { tr("tegenverhang", "adverse slope").into() } else { "0".into() };
    }
    let n = 1.0 / s;
    if n >= 100.0 { format!("1:{:.0}", (n / 5.0).round() * 5.0) } else { format!("1:{:.0}", n) }
}

fn read_maat(s: &str) -> Option<[f64; 2]> {
    let number = |v: &str| v.trim().parse::<f64>().ok().filter(|v| *v > 0.0);
    match s.split_once('x') {
        Some((a, b)) => Some([number(a)?, number(b)?]),
        None => Some([number(s)?, 0.0]),
    }
}

pub fn parse_maat(s: &str) -> Result<[f64; 2], String> {
    let t = s.trim().to_ascii_lowercase().replace(',', ".");
    let num = |v: &str| v.trim().parse::<f64>().ok().filter(|v| *v >= 300.0 && *v <= 5000.0);
    match t.split_once(['x', '*']) {
        Some((a, b)) => match (num(a), num(b)) {
            (Some(a), Some(b)) => Ok([a, b]),
            _ => Err(t!("PUT: maat in mm, bijv. 1000 of 800x1000; kreeg '{}'", "PUT: size in mm, e.g. 1000 or 800x1000; got '{}'", s)),
        },
        None => num(&t).map(|a| [a, 0.0]).ok_or_else(|| t!("PUT: maat in mm, bijv. 1000 of 800x1000; kreeg '{}'", "PUT: size in mm, e.g. 1000 or 800x1000; got '{}'", s)),
    }
}

pub fn parse_oppervlak(s: &str) -> Result<f64, String> {
    let t = s.trim().to_ascii_lowercase().replace(',', ".");
    let (v, ha) = match t.strip_suffix("ha") {
        Some(v) => (v, true),
        None => (t.strip_suffix("m2").unwrap_or(&t), false),
    };
    let v: f64 = v.trim().parse().map_err(|_| t!("OPPERVLAK: m² of ha, bijv. 12500 of 1,25ha; kreeg '{}'", "OPPERVLAK: m² or ha, e.g. 12500 or 1.25ha; got '{}'", s))?;
    Ok(if ha { v * 10_000.0 } else { v })
}

pub fn putnummers(start: &str, n: usize) -> Vec<String> {
    let digits = start.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    let (prefix, num) = start.split_at(start.len() - digits);
    let first: u64 = num.parse().unwrap_or(1);
    (0..n).map(|i| format!("{prefix}{:0width$}", first + i as u64, width = digits)).collect()
}

fn dec(v: f64, n: usize) -> String {
    format!("{v:.n$}").with_decimal_mark()
}

fn m(v: f64) -> String {
    format!("{v:.3}")
}

fn not_updated(sewer: &str, why: &str) -> String {
    t!("{} is niet bijgewerkt: {}", "{} has not been updated: {}", sewer, why)
}

fn drawn_at(site: Option<&crate::gis::site::Site>, f: f64, p: Metric) -> XY {
    match site {
        Some(s) => s.to_drawing(s.coordinates(p), f),
        None => [p[0] * f, p[1] * f],
    }
}

fn drawn_height(ctx: &Ctx, tins: &mut super::levering::Ground, p: Metric) -> Option<f64> {
    tins.sample(drawn_at(ctx.site.as_ref(), ctx.f, p)).map(|(_, z)| z / ctx.f)
}

const DESIGN_ELSEWHERE_M: f64 = 0.10;

pub struct Grond {
    tins: super::levering::Ground,
    design: Option<super::levering::Ground>,
    bron: Result<Hoogtebron, NoSource>,
    gaps: bool,
    referentie: Referentie,
    fill: Option<bool>,
    used: BTreeSet<String>,
    references: HeightReferences,
    f: f64,
    site: Option<crate::gis::site::Site>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Referentie {
    Auto,
    Ontwerp,
    Ahn,
}

impl Referentie {
    pub fn parse(s: &str) -> Option<Referentie> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "tin" | "b" | "bestaand" => Referentie::Auto,
            "ontwerp" | "n" => Referentie::Ontwerp,
            "ahn" => Referentie::Ahn,
            _ => return None,
        })
    }

    fn statuses(self) -> &'static [char] {
        match self {
            Referentie::Auto => &['B'],
            Referentie::Ontwerp => &['N', 'B'],
            Referentie::Ahn => &[],
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Referentie::Auto => "auto",
            Referentie::Ontwerp => "ontwerp",
            Referentie::Ahn => "ahn",
        }
    }
}

impl Grond {
    pub fn new(ctx: &Ctx, terrains: &Terrains, g: &Gelezen) -> Result<Grond, String> {
        let mut tins = terrains.ground(g.referentie.statuses())?;
        let bron = match g.referentie {
            Referentie::Ahn if g.choose_anew => super::hoogtebron_ahn_recorded(ctx).map_err(NoSource::NotRead),
            Referentie::Ahn => Self::ahn_again(ctx, &g.laid_on(ctx, &mut tins)).map_err(NoSource::NotRead),
            Referentie::Auto | Referentie::Ontwerp if g.choose_anew => super::ground_source(ctx),
            Referentie::Auto | Referentie::Ontwerp => Self::source_again(ctx, g, &mut tins),
        };
        tins.reset();
        let design = (g.referentie == Referentie::Auto).then(|| terrains.ground(&['N'])).transpose()?;
        Ok(Grond { tins, design, bron, gaps: false, referentie: g.referentie, fill: None, used: BTreeSet::new(), references: HeightReferences::default(), f: ctx.f, site: ctx.site.clone() })
    }

    fn source_again(ctx: &Ctx, g: &Gelezen, tins: &mut super::levering::Ground) -> Result<Hoogtebron, NoSource> {
        if g.laid.ground_names().is_empty() && !tins.is_empty() && g.laid.lies_on(&mut |p| drawn_height(ctx, tins, p)) {
            return super::ground_source(ctx);
        }
        let was = g.laid_on(ctx, tins);
        if let Some(bron) = was.source(ctx)? {
            return Ok(bron);
        }
        let tin_gone = !g.laid.putten.iter().any(|p| drawn_height(ctx, tins, p.xy).is_some());
        if was.proves_a_reference() && !was.names.contains(super::TIN) && tin_gone {
            return Err(NoSource::NotRead(t!(
                "het is gelegd op hoogtes in {} en geen hoogtebron op deze plek geeft die; een andere bron kies je met REFERENTIE=AUTO",
                "it was laid on heights in {} and no height source at this place gives those; choose another source with REFERENTIE=AUTO",
                was.reference.name()
            )));
        }
        super::ground_source(ctx)
    }

    fn ahn_again(ctx: &Ctx, was: &super::LaidOn) -> Result<Hoogtebron, String> {
        if !was.names.is_empty() || was.proves_a_reference() {
            return super::hoogtebron_ahn_recorded(ctx);
        }
        match was.source(ctx)? {
            Some(bron) if bron.source().is_ahn() => Ok(bron),
            Some(bron) => Err(t!("het is gelegd op {}, niet op het AHN", "it was laid on {}, not on AHN", bron.label())),
            None if super::ahn_is_own_choice(ctx) => super::hoogtebron_ahn_recorded(ctx),
            None => Err(tr("de hoogtes waarop het is gelegd komen niet uit het AHN", "the heights it was laid on do not come from AHN").into()),
        }
    }

    fn reset(&mut self) {
        self.references = HeightReferences::default();
        self.tins.reset();
        self.used.clear();
        self.gaps = false;
    }

    fn decide(&mut self, given: &HeightReferences, stations: impl FnOnce(&mut dyn FnMut(Metric) -> Option<f64>)) {
        self.reset();
        self.fill = Some(false);
        if let Some(reference) = self.bron.as_ref().ok().map(|b| b.reference()) {
            if !self.tins.is_empty() {
                stations(&mut |p| self.height(p));
            }
            self.references.extend(given);
            self.fill = Some(self.references.permit_fill(&reference));
            self.reset();
        }
    }

    fn sample(&mut self, net: &mut Net, step: f64) -> Vec<Bevinding> {
        self.decide(&HeightReferences::default(), |height| {
            net.sample_ground(height, step);
        });
        net.sample_ground(&mut |p| self.height(p), step)
    }

    pub fn height(&mut self, p: Metric) -> Option<f64> {
        let z = self.read(p);
        self.gaps |= z.is_none();
        z
    }

    fn design_elsewhere(&mut self, net: &Net) -> Option<(Metric, String)> {
        let design = self.design.as_mut()?;
        let mut furthest: Option<(f64, f64, usize, Metric)> = None;
        for (i, l) in net.leidingen.iter().enumerate() {
            let route = net.route(i);
            for &(x, ground) in &l.grond {
                let at = route.at(x);
                let Some((_, z)) = design.sample(drawn_at(self.site.as_ref(), self.f, at)) else { continue };
                let above = z / self.f - ground;
                if above.abs() >= DESIGN_ELSEWHERE_M && furthest.is_none_or(|(most, ..)| above.abs() > most.abs()) {
                    furthest = Some((above, x, i, at));
                }
            }
        }
        let mut both = self.references.clone();
        both.extend(design.references());
        both.for_calculation().ok()?;
        let (above, x, i, at) = furthest?;
        Some((
            at,
            t!(
                "{} ligt op {}, maar het ontwerp ligt daar tot {} m {} (leiding {}, {} m van {}): leg het riool op het ontwerp met CIV_SEWER_UPDATE RIOOL={} REFERENTIE=ONTWERP",
                "{} is laid on {}, but the design there is up to {} m {} (pipe {}, {} m from {}): lay the sewer on the design with CIV_SEWER_UPDATE RIOOL={} REFERENTIE=ONTWERP",
                net.naam,
                self.label(),
                dec(above.abs(), 2),
                if above > 0.0 { tr("hoger", "higher") } else { tr("lager", "lower") },
                net.naam_leiding(i),
                dec(x, 0),
                net.putten[net.leidingen[i].van].naam,
                super::api::quoted(&net.naam)
            ),
        ))
    }

    fn read(&mut self, p: Metric) -> Option<f64> {
        let d = drawn_at(self.site.as_ref(), self.f, p);
        if let Some((c, z)) = self.tins.sample(d) {
            self.used.insert(format!("TIN {c}"));
            self.references.extend(self.tins.references());
            return Some(z / self.f);
        }
        if self.fill != Some(true) {
            return None;
        }
        let b = self.bron.as_mut().ok()?;
        let z = b.height(d);
        if z.is_some() && self.used.insert(b.described()) {
            self.references.add(b.reference());
        }
        z
    }

    fn name_at(&mut self, p: Metric) -> Option<String> {
        let at = drawn_at(self.site.as_ref(), self.f, p);
        if self.tins.sample(at).is_some() {
            return Some(super::TIN.into());
        }
        self.bron.as_mut().ok().filter(|_| self.fill == Some(true)).and_then(|b| b.height(at).map(|_| b.id()))
    }

    fn names_at_manhole(&mut self, p: &Put) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        if !p.maaiveld_vast {
            let mut read = |at| self.name_at(at).map(|name| names.insert(name)).map(|_| 0.0);
            if read(p.xy).is_none() {
                near(&mut read, p.xy);
            }
        }
        names
    }

    fn names_along_pipe(&mut self, net: &Net, i: usize, parts: usize) -> BTreeSet<String> {
        net.places_along(i, parts).into_iter().filter_map(|at| self.name_at(at)).collect()
    }

    fn validate(&self, mut inputs: HeightReferences) -> Result<HeightReference, String> {
        self.tins.conflict()?;
        inputs.extend(&self.references);
        inputs.for_calculation()
    }

    fn recalculate(&mut self, net: &mut Net, step: f64) -> Result<Vec<String>, String> {
        let findings = self.sample(net, step);
        let mut inputs = HeightReferences::default();
        for l in net.leidingen.iter().filter(|l| (l.keeps_its_inverts() && l.bob_van.or(l.bob_naar).is_some()) || l.bob_gegeven.iter().any(Option::is_some)) {
            inputs.add(l.bob_referentie.clone());
        }
        for p in net.putten.iter().filter(|p| p.maaiveld_vast) {
            inputs.add(p.maaiveld_referentie.clone());
        }
        if net.putten.iter().any(|p| p.bob_vast.is_some()) {
            inputs.unspecified();
        }
        net.references = self.validate(inputs)?.into();
        let area = self.site.as_ref().and_then(super::ProjectArea::of);
        for k in 0..net.putten.len() {
            net.putten[k].ground_names = self.names_at_manhole(&net.putten[k]);
            net.putten[k].ground_area = area;
        }
        for i in 0..net.leidingen.len() {
            net.leidingen[i].ground_names = self.names_along_pipe(net, i, ground_parts(net.lengte(i), step));
        }
        Ok(findings.into_iter().map(|b| b.tekst).collect())
    }

    fn unread(&self, sewer: &str) -> Option<String> {
        let why = match &self.bron {
            _ if !self.gaps => return None,
            Ok(b) if self.fill == Some(true) => b.error()?,
            Err(NoSource::NotRead(why)) => why.clone(),
            _ => return None,
        };
        Some(self.refusal(sewer, &why))
    }

    fn refusal(&self, sewer: &str, why: &str) -> String {
        if self.referentie != Referentie::Ahn {
            return t!("het maaiveld van {} is niet te lezen: {}", "the ground of {} cannot be read: {}", sewer, why.trim_end_matches('.'));
        }
        t!(
            "het maaiveld van {} staat op het AHN (REFERENTIE=AHN) en dat is niet te gebruiken: {}; een andere bron kies je met CIV_SEWER_UPDATE RIOOL={} REFERENTIE=AUTO of REFERENTIE=ONTWERP",
            "the ground of {} is set to AHN (REFERENTIE=AHN), which cannot be used: {}; choose another source with CIV_SEWER_UPDATE RIOOL={} REFERENTIE=AUTO or REFERENTIE=ONTWERP",
            sewer,
            why.trim_end_matches('.'),
            super::api::quoted(sewer)
        )
    }

    fn unread_for(&self, net: &Net) -> Result<Option<String>, String> {
        let ahn_gives_nothing = self.referentie == Referentie::Ahn && self.used.is_empty() && net.putten.iter().any(|p| !p.maaiveld_vast);
        let why = self.unread(&net.naam).or_else(|| ahn_gives_nothing.then(|| self.refusal(&net.naam, tr("het geeft hier geen hoogtes", "it gives no heights here"))));
        match why {
            Some(why) if net.lacks_ground() => Err(why),
            why => Ok(why),
        }
    }

    fn other_ground(&mut self, g: &Gelezen) -> Option<String> {
        let (from, to) = if g.laid.ground_names().is_empty() { self.other_levels(g) } else { self.other_names(g) }?;
        Some(t!("het maaiveld van {} kwam uit {} en komt nu uit {}", "the ground of {} came from {} and now comes from {}", g.net.naam, from, to))
    }

    fn other_levels(&mut self, g: &Gelezen) -> Option<(String, String)> {
        let bron = self.bron.as_mut().ok().filter(|b| self.used.contains(&b.described()))?;
        let moved = g.laid.putten.iter().filter(|p| !p.maaiveld_vast).any(|p| {
            let at = drawn_at(self.site.as_ref(), self.f, p.xy);
            self.tins.sample(at).is_none() && p.direct_ground().zip(bron.height(at)).is_some_and(|(then, now)| (then - now).abs() > SAME_GROUND_M)
        });
        let from = match g.laid.references.resolve() {
            Ok(r) if r.known() => t!("een bron in {}", "a source in {}", r.name()),
            _ => tr("een bron die niet is vastgelegd", "a source that was not recorded").into(),
        };
        moved.then(|| (from, self.label()))
    }

    fn other_names(&mut self, g: &Gelezen) -> Option<(String, String)> {
        let step = super::as_chosen().step.max(0.5);
        let manholes: Vec<_> = g.laid.putten.iter().map(|p| (p.ground_names.clone(), self.names_at_manhole(p))).collect();
        let pipes: Vec<_> = (0..g.laid.leidingen.len()).map(|i| (g.laid.leidingen[i].ground_names.clone(), self.names_along_pipe(&g.laid, i, ground_parts(g.laid.lengte(i), step)))).collect();
        let (from, to): (Vec<_>, Vec<_>) = manholes.into_iter().chain(pipes).filter(|(then, now)| !then.is_empty() && !now.is_subset(then)).unzip();
        let named = |names: Vec<BTreeSet<String>>| names.into_iter().flatten().collect::<BTreeSet<_>>().iter().map(|id| super::ground_name(id)).collect::<Vec<_>>().join(" + ");
        (!from.is_empty()).then(|| (named(from), named(to)))
    }

    fn fetches_for(&mut self, net: &Net) -> bool {
        let step = super::as_chosen().step.max(0.5);
        let mut places: Vec<Metric> = net.putten.iter().filter(|p| !p.maaiveld_vast).map(|p| p.xy).collect();
        for i in 0..net.leidingen.len() {
            places.extend(net.places_along(i, ground_parts(net.lengte(i), step)));
        }
        places.into_iter().any(|p| self.tins.sample(drawn_at(self.site.as_ref(), self.f, p)).is_none())
    }

    fn source_name(&self) -> String {
        match &self.bron {
            Ok(b) => b.label(),
            Err(why) => why.clone().into(),
        }
    }

    fn for_joined(ctx: &Ctx, terrains: &Terrains, sewers: &[&Gelezen]) -> Result<Grond, String> {
        let mut joined: Option<(Grond, &str)> = None;
        for g in sewers {
            let mut own = Grond::new(ctx, terrains, g)?;
            if !own.fetches_for(&g.laid) {
                continue;
            }
            match &joined {
                None => joined = Some((own, &g.net.naam)),
                Some((first, name)) if first.source_name() != own.source_name() => return Err(t!(
                    "Riolen {} en {} liggen op verschillend maaiveld ({} en {}). Kies eerst dezelfde bron met CIV_SEWER_UPDATE RIOOL=<naam> REFERENTIE=AUTO|ONTWERP|AHN.",
                    "Sewers {} and {} are laid on different ground ({} and {}). Choose the same source first with CIV_SEWER_UPDATE RIOOL=<name> REFERENTIE=AUTO|ONTWERP|AHN.",
                    name, g.net.naam, first.source_name(), own.source_name()
                )),
                Some(_) => {}
            }
        }
        match joined {
            Some((mut ground, _)) => {
                ground.reset();
                Ok(ground)
            }
            None => Grond::new(ctx, terrains, sewers[0]),
        }
    }

    fn next_update(&mut self, g: &Gelezen, step: f64) -> Vec<String> {
        let mut next = g.clone();
        if let Err(why) = self.lay_again(&mut next, step) {
            return vec![t!("CIV_SEWER_UPDATE werkt {} nu niet bij: {}", "CIV_SEWER_UPDATE will not update {} now: {}", g.net.naam, why)];
        }
        let moved = next.net.moved();
        let moves = (!moved.is_empty()).then(|| t!("CIV_SEWER_UPDATE legt {} leiding(en) anders: {}", "CIV_SEWER_UPDATE lays {} pipe(s) differently: {}", moved.len(), moved_pipes(&moved).join("; ")));
        self.other_ground(&next).into_iter().chain(moves).collect()
    }

    fn lay_again(&mut self, g: &mut Gelezen, step: f64) -> Result<Vec<String>, String> {
        let mut warnings = self.recalculate(&mut g.net, step)?;
        warnings.extend(self.unread_for(&g.net)?);
        warnings.extend(self.other_ground(g));
        warnings.extend(g.net.bereken()?);
        warnings.extend(self.design_elsewhere(&g.net).map(|(_, why)| why));
        Ok(warnings)
    }

    pub fn label(&self) -> String {
        if self.used.is_empty() {
            return tr("geen maaiveld", "no ground level").into();
        }
        self.used.iter().cloned().collect::<Vec<_>>().join(" + ") + &self.tins.said_caveats()
    }

    fn attribution(&self) -> Option<String> {
        let b = self.bron.as_ref().ok()?;
        self.used.contains(&b.described()).then(|| b.attribution().to_owned())
    }

    pub fn note_source(&self) {
        if let Some(source) = self.attribution() {
            bridge::note_source(&source);
        }
    }

    pub fn error(&self) -> String {
        if let (Some(false), Ok(b)) = (self.fill, &self.bron) {
            return format!("{} {}.", b.label(), tr(
                "kan dit terrein niet aanvullen met dezelfde hoogtereferentie",
                "cannot fill gaps in this terrain with the same height reference",
            ));
        }
        match &self.bron {
            Ok(b) => b.error(),
            Err(e) => Some(e.clone().into()),
        }
        .unwrap_or_else(|| tr("geen TIN in de tekening en geen hoogtebron op deze plek", "no TIN in the drawing and no height source at this place").into())
    }
}

pub(super) fn num(e: &EntityType, key: &str) -> Option<f64> {
    data_value(e, key).and_then(|s| decimal(&s))
}

pub(super) fn decimal(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse().ok().filter(|v: &f64| v.is_finite())
}

pub(super) fn yes(e: &EntityType, key: &str) -> bool {
    matches!(data_value(e, key).as_deref(), Some("ja" | "1" | "true"))
}

fn centre(e: &EntityType) -> Option<XY> {
    match e {
        EntityType::Circle(c) => Some([c.center.x, c.center.y]),
        EntityType::Insert(i) => Some([i.insert_point.x, i.insert_point.y]),
        EntityType::LwPolyline(p) if !p.vertices.is_empty() => {
            let n = p.vertices.len() as f64;
            Some([p.vertices.iter().map(|v| v.location.x).sum::<f64>() / n, p.vertices.iter().map(|v| v.location.y).sum::<f64>() / n])
        }
        _ => None,
    }
}

fn route_of(ctx: &Ctx, e: &EntityType) -> Route {
    Route::new(route::drawn_points(e).into_iter().map(|p| ctx.metric_at(p)).collect())
}

pub(super) fn vertices(e: &EntityType) -> Vec<(XY, Option<f64>)> {
    match e {
        EntityType::Line(l) => vec![([l.start.x, l.start.y], Some(l.start.z)), ([l.end.x, l.end.y], Some(l.end.z))],
        EntityType::LwPolyline(p) => {
            let mut v: Vec<(XY, Option<f64>)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], Some(p.elevation))).collect();
            if p.is_closed && v.len() > 2 {
                v.push(v[0]);
            }
            v
        }
        EntityType::Polyline2D(p) => p.vertices.iter().map(|v| ([v.location.x, v.location.y], Some(v.location.z))).collect(),
        EntityType::Polyline3D(p) => p.vertices.iter().map(|v| ([v.position.x, v.position.y], Some(v.position.z))).collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone)]
struct Returned {
    manhole: usize,
    status_known: bool,
    kept_separate: Option<String>,
}

#[derive(Clone)]
pub struct Gelezen {
    pub net: Net,
    pub handles: Vec<Handle>,
    pub put_handles: Vec<Option<Handle>>,
    pub leiding_handles: Vec<Option<Handle>>,
    changes: Vec<String>,
    doubles: Vec<String>,
    returned: Vec<Returned>,
    has_labels: bool,
    erased_pipes: usize,
    existing_by_layer: usize,
    pub referentie: Referentie,
    pub verhang_auto: Vec<bool>,
    laid: Net,
    choose_anew: bool,
}

impl Gelezen {
    fn new(net: Net, referentie: Referentie, verhang_auto: Vec<bool>) -> Gelezen {
        let (puts, pipes) = (net.putten.len(), net.leidingen.len());
        Gelezen { net, handles: Vec::new(), put_handles: vec![None; puts], leiding_handles: vec![None; pipes], changes: Vec::new(), doubles: Vec::new(), returned: Vec::new(), has_labels: false, erased_pipes: 0, existing_by_layer: 0, referentie, verhang_auto, laid: Net::default(), choose_anew: true }
    }

    fn is_surveyed(&self) -> bool {
        !self.net.leidingen.is_empty() && self.net.leidingen.iter().all(|l| l.bestaand) && self.net.putten.iter().all(|p| p.bestaand)
    }

    fn drawn_as_existing(&self) -> bool {
        self.net.leidingen.iter().any(Leiding::drawn_as_existing)
    }

    fn changes(&self) -> Vec<String> {
        self.changes.iter().chain(&self.doubles).cloned().chain(self.returned.iter().map(|back| self.told(back))).collect()
    }

    fn without_doubles(&self) -> Result<(), String> {
        if self.doubles.is_empty() {
            return Ok(());
        }
        Err(t!("{}. Wis de kopie en teken een nieuwe streng met CIV_SEWER", "{}. Erase the copy and draw a new run with CIV_SEWER", first_few(&self.doubles)))
    }

    fn changes_left_in_the_drawing(&self) -> Vec<String> {
        let erased = (self.erased_pipes > 0).then(|| t!("{} leiding(en) gewist, de labels staan er nog", "{} pipe(s) deleted, the labels are still there", self.erased_pipes));
        self.changes().into_iter().chain(erased).collect()
    }

    fn told(&self, back: &Returned) -> String {
        let put = &self.net.putten[back.manhole];
        let mut told = vec![match (back.status_known, put.bestaand) {
            (true, true) => t!("bestaande put {} gewist: komt terug", "existing manhole {} deleted: comes back", put.naam),
            (true, false) => t!("put {} gewist: komt terug als nieuw werk", "manhole {} deleted: comes back as new work", put.naam),
            (false, true) => t!("put {} gewist: komt terug als bestaand, zijn eigen status staat niet meer in de tekening", "manhole {} deleted: comes back as existing, its own status is no longer in the drawing", put.naam),
            (false, false) => t!("put {} gewist: komt terug als nieuw werk, zijn eigen status staat niet meer in de tekening", "manhole {} deleted: comes back as new work, its own status is no longer in the drawing", put.naam),
        }];
        if put.maat.is_none() {
            told.push(gwsw::told(gwsw::SIZE_NOT_GIVEN).into());
        }
        if put.ground_was_not_measured() {
            told.push(tr("maaiveld uit het terrein", "ground level from the terrain").into());
        }
        if put.bestaand && put.identity.is_none() {
            told.push(tr("krijgt een nieuw GWSW-id, het oude staat niet in de tekening", "gets a new GWSW id, the old one is not in the drawing").into());
        }
        if let Some(why) = &back.kept_separate {
            told.push(why.clone());
        }
        told.join(", ")
    }

    fn laid_on(&self, ctx: &Ctx, tins: &mut super::levering::Ground) -> super::LaidOn {
        let levels = self
            .laid
            .putten
            .iter()
            .filter(|p| !p.maaiveld_vast && drawn_height(ctx, tins, p.xy).is_none())
            .filter_map(|p| Some((drawn_at(ctx.site.as_ref(), ctx.f, p.xy), p.direct_ground()?)))
            .collect();
        super::LaidOn { names: self.laid.ground_names(), areas: self.laid.putten.iter().filter_map(|p| p.ground_area).collect(), reference: self.laid.references.resolve().unwrap_or_default(), levels, ..super::LaidOn::default() }
    }
}

pub(super) fn all_laid_on(ctx: &Ctx) -> Vec<super::LaidOn> {
    let read = super::document(&["riool", "tin"], &[]).and_then(|doc| Ok((lees(&doc, ctx), super::levering::Ground::read(&doc, &['B'])?)));
    let Ok((nets, mut tins)) = read else { return Vec::new() };
    nets.iter().filter(|g| g.referentie != Referentie::Ontwerp).map(|g| g.laid_on(ctx, &mut tins)).collect()
}

pub fn lees(doc: &CadDocument, ctx: &Ctx) -> Vec<Gelezen> {
    let mut groups: std::collections::BTreeMap<String, Vec<&EntityType>> = Default::default();
    for e in doc.model_space_entities() {
        if let Some(n) = data_value(e, "riool") {
            groups.entry(n).or_default().push(e);
        }
    }
    groups.into_iter().map(|(naam, es)| lees_net(ctx, naam, &es, [])).filter(|g| !g.net.putten.is_empty() || !g.handles.is_empty()).collect()
}

fn saved_invert(z: f64) -> String {
    format!("{z:.4}")
}

fn saved_level(z: f64) -> f64 {
    saved_invert(z).parse().unwrap_or(z)
}

struct Moved {
    pipe: String,
    number: usize,
    named: bool,
    from: (f64, f64),
    to: (f64, f64),
}

impl Moved {
    fn describe(&self) -> String {
        let change = |a: f64, b: f64| format!("{} → {} m ({} m)", nap(a, 4), nap(b, 4), nap(b - a, 4));
        t!(
            "{} (LEIDING={}) begin {}, eind {}",
            "{} (LEIDING={}) start {}, end {}",
            self.pipe, self.number, change(self.from.0, self.to.0), change(self.from.1, self.to.1)
        )
    }
}

const PIPES_IN_REPLY: usize = 3;

fn first_few(pipes: &[String]) -> String {
    let more = match pipes.len().saturating_sub(PIPES_IN_REPLY) {
        0 => String::new(),
        n => t!(" en nog {}", " and {} more", n),
    };
    pipes[..pipes.len().min(PIPES_IN_REPLY)].join("; ") + &more
}

fn moved_pipes(moved: &[Moved]) -> Vec<String> {
    let mut lines: Vec<_> = moved.iter().filter(|m| m.named).map(Moved::describe).collect();
    let mut others = moved.iter().filter(|m| !m.named);
    lines.extend(others.by_ref().take(20).map(Moved::describe));
    let more = moved.len() - lines.len();
    if more > 0 {
        let changes = others.flat_map(|m| [(m.from.0, m.to.0), (m.from.1, m.to.1)]);
        let (lo, hi) = changes.filter(|(a, b)| a != b).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (a, b)| (lo.min(b - a), hi.max(b - a)));
        lines.push(t!(
            "Nog {} leiding(en) met een BOB-wijziging van {} tot {} m.",
            "{} more pipe(s) with invert changes from {} to {} m.",
            more, nap(lo, 4), nap(hi, 4)
        ));
    }
    lines
}

fn moved_text(moved: &[Moved]) -> String {
    if moved.is_empty() {
        return String::new();
    }
    t!("\nGewijzigde BOB’s\n{}", "\nChanged inverts\n{}", moved_pipes(moved).join("\n"))
}

fn moved_data<'a>(sewer: &'a str, moved: &'a [Moved]) -> impl Iterator<Item = Value> + 'a {
    moved.iter().map(move |m| json!({"riool": sewer, "leiding": m.pipe, "volgnummer": m.number, "bob_van_was": m.from.0, "bob_naar_was": m.from.1, "bob_van": m.to.0, "bob_naar": m.to.1}))
}

pub(super) fn outdated(ctx: &Ctx, terrains: &Terrains, designs: &[(String, Vec<super::terrein::Tin>)]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for g in lees(terrains.doc, ctx) {
        let mut why: Vec<String> = Vec::new();
        if !g.changes().is_empty() {
            why.push(tr("putten of strengen verplaatst of verwijderd", "manholes or pipes moved or deleted").into());
        }
        let mut ground = match terrains.ground(g.referentie.statuses()) {
            Ok(ground) => ground,
            Err(e) => {
                why.push(e);
                out.push((g.net.naam, why));
                continue;
            }
        };
        for p in g.net.putten.iter().filter(|p| !p.maaiveld_vast) {
            let at = ctx.to_drawing(ctx.coordinates(p.xy));
            let now = ground.sample(at).map(|(status, z)| (status, z / ctx.f));
            let changed = match (p.direct_ground(), now) {
                (Some(then), Some((status, z))) if (then - z).abs() > SAME_GROUND_M => Some(status),
                (None, Some((status, _))) => Some(status),
                _ => None,
            };
            let mut reasons: Vec<String> = changed.map(|status| if status == 'N' { tr("ontwerpoppervlak gewijzigd", "design surface changed") } else { tr("maaiveld gewijzigd", "ground changed") }.into()).into_iter().collect();
            if g.referentie == Referentie::Ontwerp {
                reasons.extend(designs.iter().filter(|(_, tins)| tins.iter().any(|t| t.height(at).is_some())).map(|(name, _)| t!("{} is verouderd", "{} is out of date", name)));
            }
            for r in reasons {
                if !why.contains(&r) {
                    why.push(r);
                }
            }
        }
        if why.is_empty() {
            let mut now = g.net.clone();
            now.sample_ground(&mut |p| ground.sample(ctx.to_drawing(ctx.coordinates(p))).map(|(_, z)| z / ctx.f), super::as_chosen().step.max(0.5));
            if (0..now.leidingen.len()).any(|i| !now.leidingen[i].grond_onvolledig && now.leidingen[i].drawn.as_ref().is_some_and(|d| d.cover.is_some() && !d.on_same_ground)) {
                why.push(tr("maaiveld boven een leiding gewijzigd", "ground above a pipe changed").into());
            }
            why.extend(now.kept_with_too_little_cover());
        }
        if why.is_empty() {
            match Grond::new(ctx, terrains, &g) {
                Ok(mut ground) => why.extend(ground.next_update(&g, super::as_chosen().step.max(0.5))),
                Err(e) => why.push(e),
            }
        }
        out.push((g.net.naam, why));
    }
    out
}

fn recorded_ground_names(e: &EntityType) -> BTreeSet<String> {
    data_value(e, super::GROUND_RECORD).iter().flat_map(|names| names.split('+')).filter(|n| !n.is_empty()).map(str::to_owned).collect()
}

fn joined_names(names: &BTreeSet<String>) -> String {
    names.iter().cloned().collect::<Vec<_>>().join("+")
}

fn number_label<'a>(es: &[&'a EntityType], manhole: &str) -> Option<&'a EntityType> {
    es.iter().copied().find(|e| e.common().layer.contains("PUTNUMMER") && matches!(e, EntityType::Text(text) if text.value == manhole))
}

fn status_of_layer(e: &EntityType) -> Option<nlcs::Status> {
    nlcs::Status::from_code(e.common().layer.split('-').next()?)
}

fn identity_of(e: &EntityType) -> Option<ObjectId> {
    let id = crate::identity::stored_id(e)?;
    Some((id, crate::identity::source_of(e).filter(|source| crate::identity::from_source(source) == id)))
}

fn identity_on_label(e: &EntityType) -> Option<ObjectId> {
    Some((data_value(e, MANHOLE_ID)?.parse().ok()?, data_value(e, MANHOLE_SOURCE)))
}

fn lees_net(ctx: &Ctx, naam: String, es: &[&EntityType], junctions: impl IntoIterator<Item = Put>) -> Gelezen {
    let handles: Vec<Handle> = es.iter().map(|e| e.common().handle).collect();
    let mut net = Net { naam, ..Net::default() };
    let mut put_handles = Vec::new();
    let mut recorded: Vec<Option<Metric>> = Vec::new();
    let mut moved: Vec<bool> = Vec::new();
    let mut changes = Vec::new();
    let mut returned = Vec::new();
    let mut existing_by_layer = HashSet::new();
    let mut doubles = Vec::new();
    let mut referentie = Referentie::Auto;
    let rol = |e: &EntityType| data_value(e, "rol").unwrap_or_default();
    for e in es.iter().filter(|e| rol(e) == "put") {
        let Some(c) = centre(e) else { continue };
        let Some(name) = data_value(e, "put") else { continue };
        let cur = ctx.metric_at(c);
        if let Some(first) = net.putten.iter().find(|p| p.naam == name) {
            let apart = first.xy.distance(cur);
            if apart > 1e-3 {
                doubles.push(t!("put {} staat er dubbel, {} m uit elkaar", "manhole {} is there twice, {} m apart", name, dec(apart, 2)));
            }
            continue;
        }
        let rec = num(e, "x").zip(num(e, "y")).map(|(x, y)| ctx.metric([x, y]));
        if let Some(r) = data_value(e, "referentie").and_then(|r| Referentie::parse(&r)) {
            referentie = r;
        }
        let stelsel = data_value(e, "stelsel").and_then(|s| Stelsel::parse(&s)).unwrap_or(Stelsel::Dwa);
        let maat = data_value(e, "afmeting").and_then(|s| read_maat(&s));
        let mut p = Put::new(name, cur, stelsel, maat);
        net.references.include(e);
        p.maaiveld = num(e, "maaiveld");
        p.maaiveld_schatting_m = num(e, "maaiveld_schatting_m");
        p.maaiveld_vast = yes(e, "maaiveld_vast");
        p.existing_by_status = yes(e, EXISTING_BY_STATUS_RECORD);
        p.maaiveld_referentie = HeightReference::fixed(e);
        p.bob_vast = num(e, "bob_vast");
        p.bestaand = yes(e, "bestaand");
        p.stelsel_iri = data_value(e, "stelsel_uri");
        p.bron_naam = data_value(e, "bron_naam");
        p.identity = identity_of(e);
        p.layer_status = status_of_layer(e);
        if !p.bestaand && p.layer_status == Some(nlcs::Status::B) {
            p.count_as_existing();
            existing_by_layer.insert(e.common().handle);
        }
        p.ground_names = recorded_ground_names(e);
        p.ground_area = super::ProjectArea::recorded_on(e);
        let shift = rec.map_or(0.0, |r| r.distance(cur));
        let is_moved = shift > 1e-3;
        if is_moved {
            changes.push(t!("put {} verplaatst ({} m)", "manhole {} moved ({} m)", p.naam, dec(shift, 2)));
        }
        net.putten.push(p);
        put_handles.push(Some(e.common().handle));
        recorded.push(rec);
        moved.push(is_moved);
    }
    for p in junctions {
        recorded.push(Some(p.xy));
        moved.push(false);
        put_handles.push(None);
        net.putten.push(p);
    }
    let mut leiding_handles = Vec::new();
    let mut by_layer = Vec::new();
    let mut verhang_auto = Vec::new();
    let index = |net: &Net, n: &str| net.putten.iter().position(|p| p.naam == n);
    let mut missing: Vec<String> = Vec::new();
    let mut rebent = Vec::new();
    type RawPipe = (String, String, Leiding, Option<(Metric, Metric)>, Handle, bool);
    let mut raw: Vec<RawPipe> = Vec::new();
    for e in es.iter().filter(|e| rol(e) == "leiding") {
        let (Some(van), Some(naar)) = (data_value(e, "van"), data_value(e, "naar")) else { continue };
        net.references.include(e);
        let drawn = route_of(ctx, e);
        let ends = (drawn.points().len() >= 2).then(|| (drawn.start(), drawn.end()));
        let dn = num(e, "diameter").unwrap_or(250.0);
        let mat = data_value(e, "materiaal").and_then(|s| Materiaal::parse(&s)).unwrap_or_else(|| standaard_materiaal(dn));
        let stelsel = data_value(e, "stelsel").and_then(|s| Stelsel::parse(&s)).unwrap_or(Stelsel::Dwa);
        let mut l = Leiding::new(0, 0, dn, mat, stelsel);
        l.bends = drawn.bends();
        l.keep_source_kind(&data_value(e, "type").unwrap_or_default());
        l.vorm = Vorm::of_entity(e, dn, "vorm");
        l.bob_van = num(e, "bob_van");
        l.bob_naar = num(e, "bob_naar");
        l.dekking_min = num(e, "dekking_min").unwrap_or(DEKKING);
        l.opgeslagen_dekking = num(e, "dekking_berekend");
        l.verhang_min = num(e, "verhang_min").unwrap_or_else(|| min_verhang(dn));
        l.bestaand = yes(e, "bestaand");
        l.existing_by_status = yes(e, EXISTING_BY_STATUS_RECORD);
        l.bob_geschat = ["bob_van_geschat", "bob_naar_geschat"].map(|k| yes(e, k) || yes(e, "bob_geschat"));
        if let Some(measured) = data_value(e, KEPT_END_IS_MEASURED) {
            l.keeps_its_end = true;
            l.bob_geschat[1] |= measured == "nee";
        }
        l.number = data_value(e, PIPE_NUMBER).and_then(|v| v.parse::<u32>().ok()).map(|n| n as usize);
        l.layer_status = status_of_layer(e);
        if !l.bestaand && l.layer_status == Some(nlcs::Status::B) {
            l.count_as_existing(false);
            existing_by_layer.insert(e.common().handle);
        }
        l.stelsel_iri = data_value(e, "stelsel_uri");
        l.turned = yes(e, "omgedraaid");
        l.bob_referentie = HeightReference::fixed(e);
        l.ground_names = recorded_ground_names(e);
        l.source = identity_of(e).and_then(|(id, source)| source.map(|_| id));
        l.stands_for = data_value(e, STANDS_FOR).unwrap_or_default().split(',').filter_map(|id| id.parse().ok()).collect();
        let when_laid = data_value(e, "dekking_gelegd").and_then(|text| read_cover_when_laid(&text));
        let cover_recorded = || data_value(e, "dekking_berekend").map(|_| (["dekking_van", "dekking_naar", "dekking_berekend"].map(|k| num(e, k)), None));
        let (cover, ground_parts) = when_laid.or_else(cover_recorded).unzip();
        l.drawn = l.bobs().zip(num(e, "lengte")).map(|(bobs, length)| Drawn { cover, ground_parts: ground_parts.flatten(), ..Drawn::new(bobs, length) });
        let as_laid = |name: &str, end: Metric| index(&net, name).and_then(|p| recorded[p]).unwrap_or(end);
        let kept_its_ends = Movement::as_one_whole([as_laid(&van, drawn.start()), as_laid(&naar, drawn.end())], [drawn.start(), drawn.end()]).is_some();
        let length = drawn.length();
        if let Some(was) = num(e, "lengte").filter(|was| (was - length).abs() > SAME_LEVEL_M && kept_its_ends) {
            rebent.push(t!("{}-{} {} m (was {} m)", "{}-{} {} m (was {} m)", van, naar, dec(length, 2), dec(was, 2)));
        }
        for n in [&van, &naar] {
            if index(&net, n).is_none() && !missing.contains(n) {
                missing.push(n.clone());
            }
        }
        raw.push((van, naar, l, ends, e.common().handle, data_value(e, "verhang_auto").is_none_or(|v| v == "ja")));
    }
    if !rebent.is_empty() {
        changes.push(t!("{} leiding(en) met andere bochten, de lengte telt nu langs de getekende lijn: {}", "{} pipe(s) with other bends, the length now counts along the drawn line: {}", rebent.len(), first_few(&rebent)));
    }
    raw.sort_by_key(|r| r.2.number.unwrap_or(usize::MAX));
    let has_labels = es.iter().any(|e| rol(e) == "label");
    let drawn_arrows = es.iter().filter(|e| rol(e) == "label" && e.common().layer.contains("STROMINGSRICHTING")).count();
    let erased_pipes = drawn_arrows.saturating_sub(raw.len());
    for name in &missing {
        let ins: Vec<usize> = raw.iter().enumerate().filter(|(_, r)| &r.1 == name).map(|(i, _)| i).collect();
        let outs: Vec<usize> = raw.iter().enumerate().filter(|(_, r)| &r.0 == name).map(|(i, _)| i).collect();
        let beside_existing = ins.iter().chain(&outs).find(|&&i| raw[i].2.bestaand).map(|&i| raw[i].2.stelsel);
        let pair = match (ins.as_slice(), outs.as_slice()) {
            ([a], [b]) if beside_existing.is_none() => Some((*a, *b)),
            _ => None,
        };
        if let Some((a, b)) = pair.filter(|&(a, b)| raw[a].2.layer_status == raw[b].2.layer_status) {
            let down = raw[b].clone();
            let up = &mut raw[a];
            up.1 = down.1.clone();
            if down.2.dn > up.2.dn {
                up.2.dn = down.2.dn;
                up.2.vorm = down.2.vorm.clone();
                up.2.materiaal = down.2.materiaal;
            }
            if !(up.2.bends.is_empty() && down.2.bends.is_empty()) {
                up.2.bends.extend(up.3.map(|(_, end)| end));
                up.2.bends.extend_from_slice(&down.2.bends);
            }
            up.2.bob_naar = down.2.bob_naar;
            up.2.bob_geschat[1] = down.2.bob_geschat[1];
            up.2.keeps_its_end = down.2.keeps_its_end;
            up.2.ground_names.extend(down.2.ground_names.iter().cloned());
            up.2.stands_for = up.2.sources().union(&down.2.sources()).copied().collect();
            up.2.source = None;
            up.3 = match (up.3, down.3) {
                (Some(u), Some(d)) => Some((u.0, d.1)),
                _ => None,
            };
            raw.remove(b);
            changes.push(t!("put {} verwijderd: de leidingen erdoor zijn samengevoegd", "manhole {} deleted: its pipes are joined into one", name));
        } else {
            let at = raw.iter().find_map(|r| if &r.0 == name { r.3.map(|e| e.0) } else if &r.1 == name { r.3.map(|e| e.1) } else { None });
            if let Some(at) = at {
                let label = number_label(es, name);
                let own_system = label.and_then(|e| data_value(e, "stelsel")).and_then(|s| Stelsel::parse(&s));
                let st = own_system.or(beside_existing).or_else(|| raw.iter().find(|r| &r.0 == name || &r.1 == name).map(|r| r.2.stelsel)).unwrap_or(Stelsel::Dwa);
                let labelled = label.and_then(status_of_layer);
                let bestaand = beside_existing.is_some() && labelled.map_or_else(|| ins.iter().chain(&outs).all(|&i| raw[i].2.bestaand), |status| status == nlcs::Status::B);
                let kept_separate = pair.map(|(a, b)| {
                    let pipe = |i: usize| {
                        let (from, to, l, ..) = &raw[i];
                        let status = l.layer_status.map_or("?", |s| s.code());
                        format!("{from}-{to} ({status})")
                    };
                    t!(
                        "leidingen {} en {} hebben een andere status. Geef ze eerst dezelfde status om ze samen te voegen of wis de overbodige leiding",
                        "pipes {} and {} have different statuses. Give them the same status before joining them or erase the pipe you no longer need",
                        pipe(a), pipe(b)
                    )
                });
                returned.push(Returned { manhole: net.putten.len(), status_known: beside_existing.is_none() || labelled.is_some(), kept_separate });
                let measured = label.and_then(|e| num(e, "maaiveld"));
                net.putten.push(Put {
                    bestaand,
                    layer_status: labelled,
                    maaiveld: measured,
                    maaiveld_vast: measured.is_some(),
                    existing_by_status: ins.iter().chain(&outs).all(|&i| raw[i].2.drawn_as_existing()),
                    maaiveld_referentie: label.map(HeightReference::fixed).unwrap_or_default(),
                    identity: label.and_then(identity_on_label),
                    bron_naam: label.and_then(|e| data_value(e, "bron_naam")),
                    stelsel_iri: label.and_then(|e| data_value(e, "stelsel_uri")),
                    ..Put::new(name.clone(), at, st, label.and_then(|e| data_value(e, "afmeting")).and_then(|size| read_maat(&size)))
                });
                put_handles.push(None);
                recorded.push(Some(at));
                moved.push(false);
            }
        }
    }
    let beside_its_manholes = |pipe: &RawPipe| {
        let ends = [&pipe.0, &pipe.1].map(|name| index(&net, name)).into_iter().zip(pipe.3.map_or([None; 2], |(a, b)| [Some(a), Some(b)]));
        ends.filter_map(|(put, end)| Some(recorded[put?]?.distance(end?))).fold(0.0, f64::max)
    };
    let places: Vec<(String, String, f64)> = raw.iter().map(|pipe| (pipe.0.clone(), pipe.1.clone(), beside_its_manholes(pipe))).collect();
    let mut drawn_ends = Vec::new();
    for (van, naar, mut l, ends, h, auto) in raw {
        let (Some(a), Some(b)) = (index(&net, &van), index(&net, &naar)) else { continue };
        l.van = a;
        l.naar = b;
        if existing_by_layer.contains(&h) {
            by_layer.push(net.leidingen.len());
        }
        let double = places.iter().any(|(from, to, away)| *from == van && *to == naar && *away <= 1e-3);
        if let Some((e0, e1)) = ends {
            for (p, e) in [(a, e0), (b, e1)] {
                let Some(away) = recorded[p].filter(|_| !moved[p]).map(|r| r.distance(e)).filter(|away| *away > 1e-3) else { continue };
                let naam = &net.putten[p].naam;
                if double {
                    let what = t!("leiding {}-{} staat er dubbel, één ervan {} m naast put {}", "pipe {}-{} is there twice, one of them {} m beside manhole {}", van, naar, dec(away, 2), naam);
                    doubles.push(what);
                    break;
                }
                if net.putten[p].bestaand && !l.bestaand {
                    changes.push(t!("bestaande put {} blijft staan: het eind van leiding {}-{} lag er {} m vandaan en ligt er weer op", "existing manhole {} stays: the end of pipe {}-{} lay {} m away and is back on it", naam, van, naar, dec(away, 2)));
                } else {
                    changes.push(t!("put {} verplaatst met de leiding ({} m)", "manhole {} moved with its pipe ({} m)", naam, dec(away, 2)));
                    net.putten[p].xy = e;
                    moved[p] = true;
                }
            }
        }
        drawn_ends.push(ends.map(|(start, end)| [start, end]));
        net.leidingen.push(l);
        leiding_handles.push(Some(h));
        verhang_auto.push(auto);
    }
    let mut bends_when_laid = Vec::new();
    let mut turned_with_its_manholes = Vec::new();
    let mut bends_left_behind = Vec::new();
    let mut went_further = Vec::new();
    let manhole = |p: usize| recorded[p].map(|was| route::Moved { was, now: net.putten[p].xy });
    let movements = route::SewerMovements::of((0..net.putten.len()).filter_map(manhole).collect(), net.leidingen.iter().filter_map(|l| Some([manhole(l.van)?, manhole(l.naar)?])));
    for (i, drawn) in drawn_ends.into_iter().enumerate() {
        let (van, naar) = (net.leidingen[i].van, net.leidingen[i].naar);
        let now = [net.putten[van].xy, net.putten[naar].xy];
        let as_laid = recorded[van].zip(recorded[naar]).map(|(start, end)| [start, end]);
        turned_with_its_manholes.push(as_laid.and_then(|was| movements.of_a_pipe(was, now)).map_or(0.0, |carried| carried.movement.turned));
        let of_the_line = as_laid.zip(drawn).and_then(|(was, drawn)| movements.of_a_pipe(was, drawn)).map(|carried| carried.movement).filter(|movement| !movement.at_rest());
        let bends = &mut net.leidingen[i].bends;
        bends_when_laid.push(bends.iter().map(|p| of_the_line.map_or(*p, |movement| movement.back().carry(*p))).collect::<Vec<_>>());
        let Some(drawn) = drawn.filter(|_| !bends.is_empty()) else { continue };
        match movements.of_a_pipe(drawn, now) {
            Some(carried) => {
                if !carried.movement.at_rest() {
                    bends.iter_mut().for_each(|p| *p = carried.movement.carry(*p));
                }
                went_further.extend(carried.one_end_went_further.then_some(i));
            }
            None => bends_left_behind.push(i),
        }
    }
    for (i, (l, before)) in net.leidingen.iter().zip(&bends_when_laid).enumerate() {
        for (p, bend, then) in [(l.van, l.bends.first(), before.first()), (l.naar, l.bends.last(), before.last())] {
            let Some(((bend, then), was)) = bend.zip(then).zip(recorded[p]).filter(|_| moved[p]) else { continue };
            let toward = |from: Metric, to: &Metric| (to[1] - from[1]).atan2(to[0] - from[0]);
            let turned = (toward(net.putten[p].xy, bend) - toward(was, then) - turned_with_its_manholes[i] + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
            if turned.abs() > MANHOLE_TURNS_THE_PIPE {
                bends_left_behind.retain(|left| *left != i);
                changes.push(t!(
                    "leiding {} loopt bij put {} nu {}° anders: kijk of de bocht daar nog klopt",
                    "pipe {} now runs {2}° differently at manhole {1}: check whether the bend there is still right",
                    net.naam_leiding(i), net.putten[p].naam, dec(turned.abs().to_degrees(), 0)
                ));
            }
        }
    }
    if !went_further.is_empty() {
        let names: Vec<String> = went_further.iter().map(|&i| net.naam_leiding(i)).collect();
        changes.push(t!(
            "{} leiding(en) gingen mee met hun putten, waarvan er één nog verder is verplaatst: de bochten gingen mee, kijk of dat eind nog klopt: {}",
            "{} pipe(s) went along with their manholes, one of which was moved further: the bends went along, check whether that end is still right: {}",
            names.len(), first_few(&names)
        ));
    }
    if !bends_left_behind.is_empty() {
        let names: Vec<String> = bends_left_behind.iter().map(|&i| net.naam_leiding(i)).collect();
        changes.push(t!(
            "van {} leiding(en) is een put verplaatst: het eind ging mee, de bochten bleven liggen: {}",
            "{} pipe(s) had a manhole moved: the end went along, the bends stayed where they were: {}",
            names.len(), first_few(&names)
        ));
    }
    for i in by_layer {
        let given = net.start_was_given(i);
        net.leidingen[i].count_as_existing(given);
    }
    let mut by_age: Vec<usize> = (0..net.putten.len()).collect();
    by_age.sort_by_key(|i| put_handles[*i].map_or(u64::MAX, |h| h.value()));
    let mut held = HashSet::new();
    for i in by_age {
        let taken = |id: &ObjectId| !held.insert(id.0);
        if net.putten[i].identity.as_ref().is_some_and(taken) {
            net.putten[i].identity = None;
        }
    }
    for i in 0..net.leidingen.len() {
        let (bobs, supply) = (net.leidingen[i].bobs(), net.supply(i));
        if let Some((drawn, bobs)) = net.leidingen[i].drawn.as_mut().zip(bobs) {
            (drawn.bobs, drawn.supply) = (bobs, supply);
        }
    }
    let mut laid = net.clone();
    for (l, bends) in laid.leidingen.iter_mut().zip(bends_when_laid) {
        l.bends = bends;
    }
    for (p, was) in laid.putten.iter_mut().zip(&recorded).zip(&moved).filter_map(|((p, was), moved)| moved.then_some((p, *was))) {
        p.xy = was.unwrap_or(p.xy);
    }
    Gelezen { net, handles, put_handles, leiding_handles, changes, doubles, returned, has_labels, erased_pipes, existing_by_layer: existing_by_layer.len(), referentie, verhang_auto, laid, choose_anew: false }
}

pub fn leiding_object(kind: &str, s: Stelsel, mat: Materiaal, dn: f64, vorm: Option<&Vorm>) -> String {
    let mut f = Feature::default();
    f.props.insert("type".into(), Value::String(kind.into()));
    f.props.insert("stelseltype".into(), Value::String(s.gwsw_stelsel().into()));
    f.props.insert("materiaal_leiding".into(), Value::String(mat.code().into()));
    f.props.insert("breedte_leiding".into(), json!(dn.round()));
    if let Some(vorm) = vorm {
        f.props.insert("vorm_leiding".into(), Value::String(vorm.soort.clone()));
        f.props.insert("hoogte_leiding".into(), json!(vorm.hoogte));
    }
    gwsw::nlcs_object("beheerleiding", &f).map_or_else(|| format!("{}_RIOOLLEIDING", s.code()), |o| o.name.clone())
}

fn label_object(s: Stelsel, what: &str) -> String {
    let own = format!("{}_{what}", s.code());
    [own, what.to_string()].into_iter().find(|o| nlcs::object_by_name("RI", o).is_some()).unwrap_or_else(|| format!("{}_{what}", Stelsel::NietOpgegeven.code()))
}

pub fn put_object(s: Stelsel) -> String {
    let mut f = Feature::default();
    f.props.insert("type".into(), Value::String(MANHOLE.into()));
    f.props.insert("stelseltype".into(), Value::String(s.gwsw_stelsel().into()));
    gwsw::nlcs_object("beheerput", &f).map_or_else(|| format!("{}_RIOOLPUT", s.code()), |o| o.name.clone())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tag {
    Put(usize),
    Leiding(usize),
    Overig,
}

type Written = (Vec<Handle>, Vec<(Tag, Handle)>);

#[derive(Default)]
struct Uit {
    out: Out,
    tags: Vec<(String, Tag)>,
}

impl Uit {
    fn put(&mut self, spec: &LayerSpec, e: Vec<EntityType>, tag: Tag) {
        for _ in &e {
            self.tags.push((spec.name.clone(), tag));
        }
        self.out.put(spec, e);
    }

    fn tags_in_order(&self) -> Vec<Tag> {
        let mut order: Vec<&str> = Vec::new();
        for (l, _) in &self.tags {
            if !order.contains(&l.as_str()) {
                order.push(l);
            }
        }
        let mut tagged: Vec<(usize, Tag)> = self.tags.iter().map(|(l, t)| (order.iter().position(|o| o == l).unwrap_or(0), *t)).collect();
        tagged.sort_by_key(|(i, _)| *i);
        tagged.into_iter().map(|(_, tag)| tag).collect()
    }

    fn mark(&mut self, record: impl Fn(Tag) -> Option<ExtendedDataRecord>) {
        for (tag, e) in self.tags_in_order().into_iter().zip(self.out.entities_mut()) {
            if let Some(r) = record(tag) {
                e.common_mut().extended_data.add_record(r);
            }
        }
    }

    fn write(self, label: &str, originals: Option<&[(Handle, String)]>) -> Result<Written, String> {
        let tags = self.tags_in_order();
        let handles = match originals {
            Some(originals) => self.out.write_to(label, super::LayerWrite::Append(None, originals))?,
            None => self.out.write_handles(label)?,
        };
        let pairs = tags.into_iter().zip(handles.iter().copied()).collect();
        Ok((handles, pairs))
    }
}

fn put_record(ctx: &Ctx, net: &Net, i: usize, referentie: Referentie, reference: &HeightReference) -> ExtendedDataRecord {
    let p = &net.putten[i];
    let [x, y] = ctx.coordinates(p.xy);
    let low = net.bob_laagst(i);
    let mut data = vec![
        ("riool", net.naam.clone()),
        ("rol", "put".into()),
        ("put", p.naam.clone()),
        ("stelsel", p.stelsel.told().into()),
        ("x", m(x)),
        ("y", m(y)),
        ("maaiveld", p.maaiveld.map(m).unwrap_or_default()),
        ("maaiveld_schatting_m", p.maaiveld_schatting_m.map(m).unwrap_or_default()),
        ("maaiveld_vast", if p.maaiveld_vast { "ja".into() } else { String::new() }),
        (GROUND_REPLACED_RECORD, if p.ground_was_not_measured() { "ja".into() } else { String::new() }),
        ("bob_vast", p.bob_vast.map(m).unwrap_or_default()),
        ("bob_laagst", low.map(m).unwrap_or_default()),
        ("bob_laagst_geschat", if net.bob_laagst_is_estimate(i) { "ja".into() } else { String::new() }),
        ("diepte", p.maaiveld.zip(low).map(|(g, b)| m(g - b)).unwrap_or_default()),
        ("afmeting", p.maat_text()),
        ("vorm", p.maat.map(|[_, length]| if length > 0.0 { "rechthoekig" } else { "rond" }).unwrap_or_default().into()),
        ("type", MANHOLE.into()),
        ("bestaand", if p.bestaand { "ja".into() } else { String::new() }),
        ("referentie", referentie.code().into()),
        (super::GROUND_RECORD, joined_names(&p.ground_names)),
        (super::GROUND_PLACE_RECORD, p.ground_area.map(|area| area.to_string()).unwrap_or_default()),
    ];
    if let Some(iri) = &p.stelsel_iri {
        data.push(("stelsel_uri", iri.clone()));
    }
    if let Some(naam) = &p.bron_naam {
        data.push(("bron_naam", naam.clone()));
    }
    if p.bestaand && p.existing_by_status {
        data.push((EXISTING_BY_STATUS_RECORD, "ja".into()));
    }
    if p.maaiveld_vast {
        p.maaiveld_referentie.write_fixed(&mut data);
    }
    reference.write(&mut data);
    bridge::object_data(data)
}

fn number_label_record(net: &Net, p: &Put, id: uuid::Uuid, source: Option<String>) -> ExtendedDataRecord {
    let mut data = vec![("riool", net.naam.clone()), ("rol", "label".into()), (MANHOLE_ID, id.to_string()), ("stelsel", p.stelsel.told().into())];
    let known = [
        (MANHOLE_SOURCE, source),
        ("bron_naam", p.bron_naam.clone()),
        ("stelsel_uri", p.stelsel_iri.clone()),
        ("afmeting", p.maat.map(maat_text)),
        ("maaiveld", p.maaiveld.filter(|_| p.maaiveld_vast).map(m)),
    ];
    data.extend(known.into_iter().filter_map(|(key, value)| Some((key, value?))));
    if p.maaiveld_vast {
        p.maaiveld_referentie.write_fixed(&mut data);
    }
    bridge::object_data(data)
}

fn cover_when_laid(cover: [Option<f64>; 3], parts: Option<usize>) -> String {
    cover.map(|c| c.map(m).unwrap_or_default()).into_iter().chain([parts.map(|n| n.to_string()).unwrap_or_default()]).collect::<Vec<_>>().join(";")
}

fn read_cover_when_laid(text: &str) -> Option<([Option<f64>; 3], Option<usize>)> {
    let fields: Vec<&str> = text.split(';').collect();
    let [from, to, least, parts] = fields.as_slice() else { return None };
    Some(([from, to, least].map(|z| z.parse().ok()), parts.parse().ok()))
}

fn leiding_record(net: &Net, i: usize, number: usize, auto: bool, reference: &HeightReference) -> ExtendedDataRecord {
    let l = &net.leidingen[i];
    let cover = net.cover_at_ends_and_least(i, &l.grond);
    let kept = l.drawn.as_ref().filter(|d| d.on_same_ground && net.stays_as_drawn(i)).and_then(|d| Some((d.cover?, d.ground_parts)));
    let (laid_cover, laid_parts) = kept.unwrap_or((cover, l.grond_delen));
    let [cover_van, cover_naar, least_cover] = cover.map(|c| c.map(m).unwrap_or_default());
    let len = net.lengte(i);
    let mut data = vec![
        ("riool", net.naam.clone()),
        ("rol", "leiding".into()),
        ("leiding", net.naam_leiding(i)),
        (PIPE_NUMBER, number.to_string()),
        ("van", net.putten[l.van].naam.clone()),
        ("naar", net.putten[l.naar].naam.clone()),
        ("stelsel", l.stelsel.told().into()),
        ("type", l.gwsw_soort().into()),
        ("diameter", format!("{:.0}", l.dn)),
        ("materiaal", l.materiaal.code().into()),
        ("wanddikte", format!("{:.1}", l.materiaal.wand(l.dn))),
        ("binnendiameter", if l.vorm.is_none() { format!("{:.1}", l.materiaal.binnen(l.dn)) } else { String::new() }),
        ("bob_van", l.bob_van.map(saved_invert).unwrap_or_default()),
        ("bob_naar", l.bob_naar.map(saved_invert).unwrap_or_default()),
        ("lengte", m(len)),
        ("verhang", net.verhang(i).map(|s| format!("{s:.6}")).unwrap_or_default()),
        ("dekking_van", cover_van),
        ("dekking_naar", cover_naar),
        ("dekking_berekend", least_cover),
        ("dekking_gelegd", cover_when_laid(laid_cover, laid_parts)),
        ("dekking_min", m(l.dekking_min)),
        ("verhang_min", format!("{:.6}", l.verhang_min)),
        ("verhang_auto", if auto { "ja".into() } else { "nee".into() }),
        ("bestaand", if l.bestaand { "ja".into() } else { "nee".into() }),
        (super::GROUND_RECORD, joined_names(&l.ground_names)),
    ];
    if let Some(iri) = &l.stelsel_iri {
        data.push(("stelsel_uri", iri.clone()));
    }
    if let Some(vorm) = &l.vorm {
        data.push(("vorm", vorm.soort.clone()));
        data.push(("hoogte_leiding", vorm.hoogte.map(|h| format!("{h:.0}")).unwrap_or_default()));
    }
    if !l.stands_for.is_empty() {
        data.push((STANDS_FOR, l.stands_for.iter().map(uuid::Uuid::to_string).collect::<Vec<_>>().join(",")));
    }
    if l.turned {
        data.push(("omgedraaid", "ja".into()));
    }
    if l.keeps_its_end && !l.bestaand {
        data.push((KEPT_END_IS_MEASURED, if l.bob_geschat[1] { "nee" } else { "ja" }.into()));
    }
    if l.bestaand {
        for (k, geschat) in [("bob_van_geschat", l.bob_geschat[0]), ("bob_naar_geschat", l.bob_geschat[1])] {
            if geschat {
                data.push((k, "ja".into()));
            }
        }
    }
    if l.drawn_as_existing() {
        data.push((EXISTING_BY_STATUS_RECORD, "ja".into()));
    }
    if l.bestaand {
        l.bob_referentie.write_fixed(&mut data);
    }
    reference.write(&mut data);
    bridge::object_data(data)
}

fn styled(mut e: EntityType, spec: &LayerSpec, k: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    let c = e.common_mut();
    c.layer = spec.name.clone();
    c.color = Color::ByLayer;
    c.linetype_scale = k;
    if let Some(d) = data {
        c.extended_data.add_record(d.clone());
    }
    e
}

fn pline(pts: Vec<XY>, closed: bool, spec: &LayerSpec, k: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    crate::emit::polylines(&[(pts, closed)], &spec.name, k, data).remove(0)
}

fn aligned(mut t: EntityType, h: TextHorizontalAlignment, v: TextVerticalAlignment) -> EntityType {
    if let EntityType::Text(tx) = &mut t {
        tx.horizontal_alignment = h;
        tx.vertical_alignment = v;
    }
    t
}

fn drawn_status(ctx: &Ctx, bestaand: bool, previous: Option<nlcs::Status>) -> nlcs::Status {
    match (bestaand, previous.unwrap_or(ctx.opt.nlcs.status)) {
        (true, nlcs::Status::V) if previous.is_some() => nlcs::Status::V,
        (true, _) => nlcs::Status::B,
        (false, nlcs::Status::B) => nlcs::Status::N,
        (false, status) => status,
    }
}

fn draw_plan(ctx: &Ctx, net: &Net, g: &Gelezen, labels: bool, out: &mut Uit) -> Result<(), String> {
    let reference = net.references.for_calculation()?;
    let (f, k) = (ctx.f, ctx.k);
    let numbers = net.pipe_numbers();
    let tag = record(&[("riool", net.naam.clone()), ("rol", "label".into())]);
    let tag = Some(&tag);
    for (i, l) in net.leidingen.iter().enumerate() {
        let layer = |name: &str, el: Element| ctx.layer_in(drawn_status(ctx, l.bestaand, l.layer_status), "RI", name, el);
        let label_layer = |what: &str| layer(&label_object(l.stelsel, what), Element::T);
        let spec = layer(&l.nlcs_object(), Element::G)?;
        let (pa, pb) = (&net.putten[l.van], &net.putten[l.naar]);
        let route = net.route(i);
        let data = leiding_record(net, i, numbers[i], g.verhang_auto.get(i).copied().unwrap_or(true), &reference);
        out.put(&spec, vec![pline(route.points().iter().map(|&p| ctx.drawn_at(p)).collect(), false, &spec, k, Some(&data))], Tag::Leiding(i));
        if !labels {
            continue;
        }
        let len = route.length();
        if len * f < 1e-9 {
            continue;
        }
        let beside = |along: f64, side: f64| {
            let (at, dir) = (ctx.drawn_at(route.at(along)), route.span_at(along).direction());
            [at[0] - dir.sin() * side, at[1] + dir.cos() * side]
        };
        let turned_along = |along: f64| crate::emit::readable(route.span_at(along).direction());
        let middle = route.span_at(len / 2.0);
        let centre = middle.starts_at + middle.length() / 2.0;
        let arrow = layer(&label_object(l.stelsel, "STROMINGSRICHTING"), Element::G)?;
        let (c, dir) = (beside(centre, 0.0), middle.direction());
        let in_arrow = |ahead: f64, side: f64| [c[0] + (dir.cos() * ahead - dir.sin() * side) * k, c[1] + (dir.sin() * ahead + dir.cos() * side) * k];
        out.put(&arrow, vec![pline(vec![in_arrow(-1.5, 1.0), in_arrow(1.5, 0.0), in_arrow(-1.5, -1.0)], false, &arrow, k, tag)], Tag::Overig);
        let pipe_t = layer(&l.nlcs_object(), Element::T)?;
        let text = format!("{}  L={} m  i={}", l.label(), dec(len, 2), net.verhang_told(i));
        out.put(&pipe_t, vec![ctx.text(beside(centre, -2.2 * k), &text, 1.8, turned_along(centre), &pipe_t, tag)], Tag::Overig);
        let bob_t = label_layer("BOB")?;
        let [level_van, level_naar] = l.told_levels();
        let (from_start, from_end) = (pa.straal() + 8.0 * k / f, pb.straal() + 8.0 * k / f);
        if len > from_start + from_end {
            for (along, level) in [(from_start, level_van), (len - from_end, level_naar)] {
                out.put(&bob_t, vec![ctx.text(beside(along, 1.6 * k), &format!("{} {}", tr("BOB", "IL"), level), 1.8, turned_along(along), &bob_t, tag)], Tag::Overig);
            }
        }
    }
    for (i, p) in net.putten.iter().enumerate() {
        let label_layer = |s: Stelsel, what: &str| ctx.layer_in(drawn_status(ctx, p.bestaand, p.layer_status), "RI", &label_object(s, what), Element::T);
        let spec = ctx.layer_in(drawn_status(ctx, p.bestaand, p.layer_status), "RI", &put_object(p.stelsel), Element::G)?;
        let c = ctx.drawn_at(p.xy);
        let data = put_record(ctx, net, i, g.referentie, &reference);
        let dir = net
            .outgoing(i)
            .chain(net.incoming(i))
            .next()
            .map(|j| {
                let route = net.route(j);
                route.span_at(if net.leidingen[j].van == i { 0.0 } else { route.length() }).direction()
            })
            .unwrap_or(0.0);
        let [breadth, length] = p.symbol();
        let (id, source) = p.identity.clone().unwrap_or_else(|| (uuid::Uuid::new_v4(), None));
        let mut e = if length > 0.0 {
            let (hw, hl) = (breadth / 2000.0 * f, length / 2000.0 * f);
            let (u, v) = ([dir.cos(), dir.sin()], [-dir.sin(), dir.cos()]);
            let corner = |a: f64, b: f64| [c[0] + u[0] * a + v[0] * b, c[1] + u[1] * a + v[1] * b];
            pline(vec![corner(-hl, -hw), corner(hl, -hw), corner(hl, hw), corner(-hl, hw)], true, &spec, k, Some(&data))
        } else {
            styled(EntityType::Circle(Circle::from_center_radius(Vector3::new(c[0], c[1], 0.0), breadth / 2000.0 * f)), &spec, 1.0, Some(&data))
        };
        e.common_mut().extended_data.add_record(crate::identity::kept(id, source.as_deref()));
        out.put(&spec, vec![e], Tag::Put(i));
        if !labels {
            continue;
        }
        let n = [-dir.sin(), dir.cos()];
        let r = p.straal() * f;
        let place = |side: f64, half_w: f64, half_h: f64| {
            let d = r + 1.0 * k + n[0].abs() * half_w + n[1].abs() * half_h;
            [c[0] + n[0] * d * side, c[1] + n[1] * d * side]
        };
        let nr_t = label_layer(p.stelsel, "PUTNUMMER")?;
        let w_nr = p.naam.chars().count() as f64 * 2.5 * 0.4 * k;
        let known = number_label_record(net, p, id, source);
        out.put(&nr_t, vec![ctx.text(place(1.0, w_nr, 1.25 * k), &p.naam, 2.5, 0.0, &nr_t, Some(&known))], Tag::Overig);
        if let Some(z) = p.maaiveld {
            let mv_t = label_layer(p.stelsel, "PUTDEKSELNIVEAU")?;
            let s = format!("{} {}", tr("mv", "GL"), p.ground_label(z));
            let w = s.chars().count() as f64 * 1.8 * 0.4 * k;
            out.put(&mv_t, vec![ctx.text(place(-1.0, w, 0.9 * k), &s, 1.8, 0.0, &mv_t, tag)], Tag::Overig);
        }
    }
    Ok(())
}

type NetHandles = (Vec<Handle>, Vec<Option<Handle>>, Vec<Option<Handle>>);

fn write_net(ctx: &Ctx, g: &Gelezen, labels: bool, originals: Option<&[(Handle, String)]>, label: &str) -> Result<NetHandles, String> {
    let mut out = Uit::default();
    draw_plan(ctx, &g.net, g, labels, &mut out)?;
    if originals.is_some() && out.out.is_empty() {
        return Err(tr("Geen vervangende rioolobjecten om te plaatsen.", "No replacement sewer entities to add.").into());
    }
    let (handles, pairs) = out.write(label, originals)?;
    Ok(index_net(g, handles, pairs))
}

fn index_net(g: &Gelezen, handles: Vec<Handle>, pairs: Vec<(Tag, Handle)>) -> NetHandles {
    bridge::index_add("riool", &g.net.naam, &handles, true);
    let mut puts = vec![None; g.net.putten.len()];
    let mut pipes = vec![None; g.net.leidingen.len()];
    for (t, h) in pairs {
        match t {
            Tag::Put(i) => puts[i] = Some(h),
            Tag::Leiding(i) => pipes[i] = Some(h),
            Tag::Overig => {}
        }
    }
    (handles, puts, pipes)
}

fn original_layers(doc: &CadDocument, handles: impl IntoIterator<Item = Handle>) -> Result<Vec<(Handle, String)>, String> {
    handles.into_iter().map(|handle| {
        doc.get_entity(handle)
            .map(|e| (handle, e.common().layer.clone()))
            .ok_or_else(|| t!("Origineel rioolobject {} ontbreekt.", "Original sewer entity {} is missing.", handle_text(handle)))
    }).collect()
}

fn note_net(ctx: &Ctx, net: &Net, puts: &[Option<Handle>], pipes: &[Option<Handle>], warnings: &[String], source: &str) {
    let h = |x: &Option<Handle>| x.map(handle_text).unwrap_or_default();
    let putten: Vec<Value> = net
        .putten
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let low = net.bob_laagst(i);
            let [x, y] = ctx.coordinates(p.xy);
            json!({"naam": p.naam, "x": x, "y": y, "maaiveld": p.maaiveld, "maaiveld_schatting_m": p.maaiveld_schatting_m,
                "bob_laagst": low, "bob_laagst_geschat": net.bob_laagst_is_estimate(i), "diepte": p.maaiveld.zip(low).map(|(g, b)| g - b), "afmeting": p.maat_text(), "bestaand": p.bestaand, "status": drawn_status(ctx, p.bestaand, p.layer_status).code(), "handle": h(&puts.get(i).copied().flatten())})
        })
        .collect();
    let numbers = net.pipe_numbers();
    let leidingen: Vec<Value> = net
        .leidingen
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let cover = net.dekking(i);
            let min_cover = cover.iter().map(|c| c.1).reduce(f64::min);
            let low = l.grond.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1));
            json!({
                "maaiveld_laagst": low.map(|g| g.1), "maaiveld_laagst_op": low.map(|g| g.0),
                "naam": net.naam_leiding(i), "volgnummer": numbers[i], "van": net.putten[l.van].naam, "naar": net.putten[l.naar].naam,
                "stelsel": l.stelsel.told(), "soort": l.gwsw_soort(), "diameter": l.dn, "vorm": l.vorm.as_ref().map(Vorm::told), "hoogte": l.vorm.as_ref().and_then(|v| v.hoogte), "materiaal": l.materiaal.code(), "binnendiameter": l.vorm.is_none().then(|| l.materiaal.binnen(l.dn)),
                "wanddikte": l.materiaal.wand(l.dn), "lengte": net.lengte(i), "verhang": net.verhang(i), "verhang_tekst": net.verhang_told(i),
                "bob_van": l.bob_van, "bob_naar": l.bob_naar, "bob_van_geschat": l.estimated()[0], "bob_naar_geschat": l.estimated()[1], "dekking_min": min_cover, "dekking_eis": l.dekking_min, "verhang_eis": l.verhang_min,
                "bestaand": l.bestaand, "status": drawn_status(ctx, l.bestaand, l.layer_status).code(), "handle": h(&pipes.get(i).copied().flatten()),
            })
        })
        .collect();
    api::note("riool", net.naam.clone());
    api::note("stelsel", net.stelsel().told());
    api::note("putten", putten);
    api::note("leidingen", leidingen);
    api::note("waarschuwingen", warnings.to_vec());
    api::note("maaiveld", source);
}

fn summary(net: &Net) -> String {
    let len: f64 = (0..net.leidingen.len()).map(|i| net.lengte(i)).sum();
    let bobs: Vec<f64> = net.leidingen.iter().flat_map(|l| [l.bob_van, l.bob_naar]).flatten().collect();
    let highest = bobs.iter().copied().reduce(f64::max);
    let lowest = bobs.iter().copied().reduce(f64::min);
    let missing = match net.zonder_bob() {
        0 => String::new(),
        n => t!(", van {} leidingen is de BOB onbekend", ", the invert of {} pipes is unknown", n),
    };
    let depth = (0..net.putten.len()).filter_map(|i| net.putten[i].maaiveld.zip(net.bob_laagst(i)).map(|(g, b)| g - b)).reduce(f64::max);
    t!(
        "{} putten, {} leidingen, {} m; BOB {} tot {}{}{}",
        "{} manholes, {} pipes, {} m; invert {} to {}{}{}",
        net.putten.len(),
        net.leidingen.len(),
        dec(len, 1),
        known_level(highest),
        known_level(lowest),
        missing,
        depth.map(|d| t!(", diepste put {} m", ", deepest manhole {} m", dec(d, 2))).unwrap_or_default()
    )
}

fn net_number(name: &str) -> Option<usize> {
    name.strip_prefix("Riool ").or_else(|| name.strip_prefix("Sewer ")).and_then(|v| v.trim().parse::<usize>().ok())
}

fn next_name(nets: &[Gelezen]) -> String {
    let mut n = 0;
    for name in nets.iter().map(|g| g.net.naam.clone()).chain(bridge::index_read().into_iter().filter(|(k, _, _)| k == "riool").map(|(_, n, _)| n)) {
        if let Some(v) = net_number(&name) {
            n = n.max(v);
        }
    }
    format!("{} {}", tr("Riool", "Sewer"), n + 1)
}

pub enum Invoer {
    Lijn(Option<Handle>),
    Punten(Vec<XY>),
    Project(Vec<XY>),
}

#[derive(Clone, Debug)]
pub struct Ontwerp {
    pub stelsel: Stelsel,
    pub dn: Option<f64>,
    pub materiaal: Option<Materiaal>,
    pub dekking: Option<f64>,
    pub verhang: Option<f64>,
    pub bob: Option<f64>,
    pub put: Option<[f64; 2]>,
    pub putnr: Option<String>,
    pub naam: Option<String>,
    pub omkeren: bool,
    pub referentie: Referentie,
}

pub const ONTWERP_ARGS: &[&str] = &["LIJN", "PUNTEN", "STELSEL", "DIAMETER", "MATERIAAL", "DEKKING", "VERHANG", "BOB", "PUT", "PUTNR", "NAAM", "OMKEREN", "MAAIVELD"];

fn ja(v: Option<&str>) -> bool {
    matches!(v.map(|s| s.to_ascii_lowercase()).as_deref(), Some("ja" | "yes" | "1" | "true" | "aan"))
}

impl Ontwerp {
    pub fn from_args(a: &api::Args) -> Result<Ontwerp, String> {
        let stelsel = match a.str("STELSEL") {
            Some(s) => Stelsel::parse(s).filter(|s| s.can_be_designed()).ok_or(tr("STELSEL: DWA, HWA, GWA of ITR", "STELSEL: DWA, HWA, GWA or ITR"))?,
            None => Stelsel::Dwa,
        };
        let materiaal = a.str("MATERIAAL").map(|s| Materiaal::parse(s).ok_or(tr("MATERIAAL: beton, PVC, PP, PE of gres", "MATERIAAL: beton (concrete), PVC, PP, PE or gres (vitrified clay)"))).transpose()?;
        let bob = match a.str("BOB") {
            Some(s) if s.eq_ignore_ascii_case("auto") => None,
            Some(_) => a.f64("BOB")?,
            None => None,
        };
        let dn = a.f64("DIAMETER")?;
        if dn.is_some_and(|d| !(100.0..=4000.0).contains(&d)) {
            return Err(tr("DIAMETER in mm, 100 tot 4000", "DIAMETER in mm, 100 to 4000").into());
        }
        let dekking = a.f64("DEKKING")?;
        if dekking.is_some_and(|d| !(0.0..=10.0).contains(&d)) {
            return Err(tr("DEKKING in m, 0 tot 10", "DEKKING in m, 0 to 10").into());
        }
        Ok(Ontwerp {
            stelsel,
            dn,
            materiaal,
            dekking,
            verhang: a.str("VERHANG").map(parse_verhang).transpose()?,
            bob,
            put: a.str("PUT").map(parse_maat).transpose()?,
            putnr: a.str("PUTNR").map(str::to_string),
            naam: a.str("NAAM").map(str::to_string),
            omkeren: ja(a.str("OMKEREN")),
            referentie: match a.str("MAAIVELD") {
                Some(s) => Referentie::parse(s).ok_or(tr("MAAIVELD: AUTO (TIN, anders AHN), ONTWERP (ontwerp-TIN eerst) of AHN", "MAAIVELD: AUTO (TIN, else the height source), ONTWERP (design TIN first) or AHN"))?,
                None => Referentie::Auto,
            },
        })
    }
}

impl Default for Ontwerp {
    fn default() -> Self {
        Ontwerp { stelsel: Stelsel::Dwa, dn: None, materiaal: None, dekking: None, verhang: None, bob: None, put: None, putnr: None, naam: None, omkeren: false, referentie: Referentie::Auto }
    }
}

const LONGEST_PIPE_M: f64 = 5_000.0;

fn too_far_on(number: usize, from: Metric, to: Metric) -> Option<String> {
    let far = from.distance(to);
    (far > LONGEST_PIPE_M).then(|| t!(
        "put {} ligt {} km van put {} en een leiding is hoogstens {} km lang. Controleer het punt",
        "manhole {} is {} km from manhole {} and a pipe is at most {} km long. Check the point",
        number, dec(far / 1000.0, 1), number - 1, dec(LONGEST_PIPE_M / 1000.0, 0)
    ))
}

pub fn next_manhole(opt: &super::CivielOptions, before: &[XY], at: XY) -> Result<(), String> {
    let Some(last) = before.last() else { return Ok(()) };
    let ctx = Ctx::new(opt)?;
    too_far_on(before.len() + 1, ctx.metric_at(*last), ctx.metric_at(at)).map_or(Ok(()), Err)
}

struct Line {
    joined: u64,
    served: u64,
    doing: &'static str,
}

struct Turn {
    tab: u64,
    place: u64,
    label: &'static str,
}

static LINES: (Mutex<BTreeMap<u64, Line>>, Condvar) = (Mutex::new(BTreeMap::new()), Condvar::new());

impl Turn {
    fn join(label: &'static str) -> Option<Turn> {
        let tab = bridge::target()?.tab_id;
        let (place, ahead) = {
            let mut lines = LINES.0.lock().unwrap_or_else(|e| e.into_inner());
            let line = lines.entry(tab).or_insert(Line { joined: 0, served: 0, doing: label });
            line.joined += 1;
            (line.joined - 1, (line.served + 1 < line.joined).then_some(line.doing))
        };
        let turn = Turn { tab, place, label };
        if let Some(doing) = ahead {
            bridge::push_info(&t!("{}: nog bezig in deze tekening. {} volgt zodra dat klaar is.", "{}: still running in this drawing. {} follows when it is done.", doing, label));
        }
        Some(turn)
    }

    fn comes(&self) -> MutexGuard<'static, BTreeMap<u64, Line>> {
        let lines = LINES.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut lines = LINES.1.wait_while(lines, |lines| lines[&self.tab].served < self.place).unwrap_or_else(|e| e.into_inner());
        if let Some(line) = lines.get_mut(&self.tab) {
            line.doing = self.label;
        }
        lines
    }

    fn wait(label: &'static str) -> Option<Turn> {
        let turn = Turn::join(label)?;
        drop(turn.comes());
        Some(turn)
    }

    fn wait_for_the_sewers_meant(ctx: &Ctx, naam: Option<String>, label: &'static str) -> Result<(Option<Turn>, Vec<String>), String> {
        let turn = Turn::join(label);
        let names = meant(ctx, naam)?;
        if let Some(turn) = &turn {
            drop(turn.comes());
        }
        Ok((turn, names))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut lines = self.comes();
        if let Some(line) = lines.get_mut(&self.tab) {
            line.served += 1;
        }
        lines.retain(|_, line| line.served < line.joined);
        LINES.1.notify_all();
    }
}

fn input_points(ctx: &Ctx, doc: &CadDocument, input: Invoer) -> Result<Vec<Metric>, String> {
    let pts: Vec<Metric> = match input {
        Invoer::Project(p) => p.into_iter().map(|q| ctx.metric(q)).collect(),
        Invoer::Punten(p) => p.into_iter().map(|q| ctx.metric_at(q)).collect(),
        Invoer::Lijn(h) => {
            let e = match h {
                Some(h) => doc.get_entity(h).ok_or_else(|| t!("geen element met handle {}", "no entity with handle {}", handle_text(h)))?,
                None => {
                    let sel: HashSet<Handle> = bridge::selection()?.into_iter().collect();
                    let found: Vec<&EntityType> = doc.model_space_entities().filter(|e| sel.contains(&e.common().handle) && vertices(e).len() >= 2).collect();
                    match found.len() {
                        1 => found[0],
                        0 => return Err(tr("selecteer een polylijn met de putten op de hoekpunten, of geef LIJN=<handle> of PUNTEN=x,y;x,y;…", "select a polyline with the manholes at its vertices, or give LIJN=<handle> or PUNTEN=x,y;x,y;…").into()),
                        n => return Err(t!("{} lijnen geselecteerd: selecteer er één", "{} lines selected: select one", n)),
                    }
                }
            };
            if matches!(e, EntityType::LwPolyline(p) if p.vertices.iter().any(|v| v.bulge.abs() > 1e-9)) {
                bridge::info(tr("Riolering: bogen in de polylijn worden recht tussen de putten gelegd.", "Sewers: arcs in the polyline become straight pipes between the manholes."));
            }
            vertices(e).into_iter().map(|(p, _)| ctx.metric_at(p)).collect()
        }
    };
    let mut out: Vec<Metric> = Vec::new();
    for p in pts {
        if out.last().is_none_or(|q| q.distance(p) > 0.01) {
            out.push(p);
        }
    }
    if out.len() < 2 {
        return Err(tr("een riool heeft minstens twee putten nodig", "a sewer needs at least two manholes").into());
    }
    match out.windows(2).enumerate().find_map(|(i, w)| too_far_on(i + 2, w[0], w[1])) {
        Some(why) => Err(why),
        None => Ok(out),
    }
}

fn put_near(nets: &[Gelezen], p: Metric) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for (n, g) in nets.iter().enumerate() {
        for (i, q) in g.net.putten.iter().enumerate() {
            let d = q.xy.distance(p);
            if d <= q.straal().max(0.5) && best.is_none_or(|b| d < b.0) {
                best = Some((d, n, i));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

fn next_putnr(net: &Net, others: &[Gelezen], netnr: u64) -> String {
    let numbers = |net: &Net| net.putten.iter().filter_map(|p| p.naam.strip_prefix('P')?.parse::<u64>().ok()).collect::<Vec<_>>();
    if let Some(last) = numbers(net).into_iter().max() {
        return format!("P{}", last + 1);
    }
    let used: HashSet<u64> = others.iter().flat_map(|g| numbers(&g.net)).map(|n| n / 100).collect();
    let free = (netnr..).find(|hundred| !used.contains(hundred)).unwrap_or(netnr);
    format!("P{}", free * 100 + 1)
}

fn route_update(ctx: &Ctx, net: &Net, system: Stelsel, manholes: &[usize]) -> String {
    let args = api::Args::of_a_line(ctx.opt.typed.as_deref().unwrap_or_default());
    let mut changes = args.only(&["DIAMETER", "MATERIAAL", "DEKKING", "VERHANG"]);
    if matches!(ctx.opt.nlcs.status, nlcs::Status::T | nlcs::Status::V) {
        changes.insert("STATUS".into(), ctx.opt.nlcs.status.code().into());
    }
    let changes = api::spelled(&changes);
    let names = manholes.iter().map(|&i| net.putten[i].naam.replace('%', "%25").replace(';', "%3B")).collect::<Vec<_>>().join(";");
    let route = api::quoted(&format!("{}:{names}", system.code()));
    let sewer = api::quoted(&net.naam);
    format!("CIV_SEWER_UPDATE RIOOL={sewer} TRAJECT={route} {changes}").trim_end().to_owned()
}

fn same_connection(ctx: &Ctx, pipe: &Leiding, system: Stelsel, a: usize, b: usize) -> bool {
    ctx.same_status(drawn_status(ctx, pipe.bestaand, pipe.layer_status))
        && pipe.stelsel == system && ((a, b) == (pipe.van, pipe.naar) || (a, b) == (pipe.naar, pipe.van))
}

fn route_pipes(ctx: &Ctx, net: &Net, handles: &[Option<Handle>], system: Stelsel, manholes: &[usize]) -> Result<Vec<Option<usize>>, String> {
    let mut pipes = Vec::new();
    let mut doubles = Vec::new();
    for pair in manholes.windows(2) {
        let found: Vec<_> = net.leidingen.iter().enumerate().filter(|(_, l)| same_connection(ctx, l, system, pair[0], pair[1])).map(|(i, _)| i).collect();
        pipes.push(found.first().copied());
        if found.len() > 1 {
            let ids = found.iter().filter_map(|&j| handles[j].map(api::handle_text)).collect::<Vec<_>>().join(", ");
            doubles.push(format!("{} ({ids})", net.naam_leiding(found[0])));
        }
    }
    if !doubles.is_empty() {
        let mut msg = t!(
            "In {} liggen meerdere {}-leidingen per putpaar: {}. Wis alleen de overtollige leidingen. Laat er per paar één liggen.",
            "In {} several {} pipes connect each manhole pair listed here: {}. Erase only the extra pipes, leaving one per pair.",
            net.naam, system.code(), doubles.join("; ")
        );
        if !ctx.same_status(nlcs::Status::B) && pipes.iter().all(Option::is_some) {
            msg.push_str(&t!(" Werk daarna dit traject bij met:\n{}", " Then update this route with:\n{}", route_update(ctx, net, system, manholes)));
        }
        return Err(msg);
    }
    Ok(pipes)
}

fn design_route(ctx: &Ctx, net: &Net, handles: &[Option<Handle>], route: &str) -> Result<Vec<usize>, String> {
    let invalid = || t!(
        "TRAJECT={route} past niet op de ontwerpleidingen van {}. Geef het stelsel en de putten in volgorde, bijvoorbeeld TRAJECT=DWA:P101;P102;P103.",
        "TRAJECT={route} does not match the design pipes of {}. Give the system and manholes in order, e.g. TRAJECT=DWA:P101;P102;P103.",
        net.naam
    );
    let (system, names) = route.split_once(':').ok_or_else(invalid)?;
    let system = Stelsel::parse(system).ok_or_else(invalid)?;
    let manholes = names.split(';').map(|s| {
        let name = s.replace("%3B", ";").replace("%25", "%");
        net.putten.iter().position(|p| p.naam == name)
    }).collect::<Option<Vec<_>>>().filter(|v| v.len() >= 2).ok_or_else(invalid)?;
    route_pipes(ctx, net, handles, system, &manholes)?.into_iter().collect::<Option<_>>().ok_or_else(invalid)
}

fn existing_run(ctx: &Ctx, doc: &CadDocument, g: &Gelezen, manholes: &[usize], system: Stelsel) -> Result<(), String> {
    let net = &g.net;
    let spans = route_pipes(ctx, net, &g.leiding_handles, system, manholes)?;
    if spans.iter().all(Option::is_none) {
        return Ok(());
    }
    let args = api::Args::of_a_line(ctx.opt.typed.as_deref().unwrap_or_default());
    if spans.iter().any(Option::is_none) {
        let mut msg = t!(
            "Een deel van deze lijn ligt al in ‘{}’ ({}). Niets getekend. Teken alleen de ontbrekende delen met:",
            "Part of this line already belongs to ‘{}’ ({}). Nothing drawn. Draw only the missing connections with:",
            net.naam, system.code()
        );
        let mut i = 0;
        while i < spans.len() {
            if spans[i].is_some() {
                i += 1;
                continue;
            }
            let start = i;
            while i < spans.len() && spans[i].is_none() {
                i += 1;
            }
            let points = manholes[start..=i].iter().map(|&j| {
                let [x, y] = ctx.coordinates(net.putten[j].xy);
                format!("{x},{y}")
            }).collect::<Vec<_>>().join(";");
            let mut settings = args.only(&["DIAMETER", "MATERIAAL", "DEKKING", "VERHANG", "PUT", "PUTNR", "MAAIVELD", "STATUS", "SCHAAL", "STAP", "LABELS"]);
            if start == 0 {
                settings.extend(args.only(&["BOB"]));
            }
            msg.push_str(format!("\nCIV_SEWER PUNTEN={points} STELSEL={} {}", system.code(), api::spelled(&settings)).trim_end());
        }
        return Err(msg);
    }
    let mut msg = t!(
        "Op deze lijn ligt al ‘{}’ ({}). Niets getekend.",
        "‘{}’ ({}) already follows this line. Nothing drawn.",
        net.naam, system.code()
    );
    if spans.iter().flatten().any(|&i| net.leidingen[i].bestaand) {
        return Err(msg + tr(" De bestaande leidingen en gemeten hoogten blijven behouden.", " The existing pipes and measured levels are preserved."));
    }
    let omitted = args.only(&["BOB", "PUT", "PUTNR", "OMKEREN", "NAAM", "MAAIVELD"]);
    if !omitted.is_empty() {
        msg.push_str(&t!(" Niet overgenomen: {}.", " Not included in the update: {}.", api::spelled(&omitted)));
    }
    if ctx.same_status(nlcs::Status::N) && g.leiding_handles.iter().flatten().all(|&h| doc.get_entity(h).is_some_and(|e| crate::object_data::value(e, "bestaand").is_none())) {
        msg.push_str(&t!(
            " Deze oudere tekening mist de leidingstatus. Is het hele riool bestaand? Geef dan eerst de volgende opdracht en teken het ontwerp daarna opnieuw:\nCIV_SEWER_UPDATE RIOOL={} STATUS=B\n",
            " This older drawing lacks pipe status. If the entire sewer is existing, run this first and then draw the design again:\nCIV_SEWER_UPDATE RIOOL={} STATUS=B\n",
            api::quoted(&net.naam)
        ));
    }
    Err(msg + &t!(" Werk dit traject bij met:\n{}", " Update this route with:\n{}", route_update(ctx, net, system, manholes)))
}

pub fn ontwerp(opt: &super::CivielOptions, input: Invoer, o: Ontwerp, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let _turn = Turn::wait(tr("Riool ontwerpen", "Design sewer"));
    let extra: Vec<Handle> = match &input {
        Invoer::Lijn(Some(h)) => vec![*h],
        _ => Vec::new(),
    };
    let doc = super::document(&["riool", "tin"], &extra)?;
    let mut pts = input_points(&ctx, &doc, input)?;
    if o.omkeren {
        pts.reverse();
    }
    let mut nets = lees(&doc, &ctx);
    let join_end = put_near(&nets, *pts.last().unwrap());
    let join_start = put_near(&nets, pts[0]);
    let existing = |p: Metric, g: &Gelezen| g.net.putten.iter().position(|q| q.xy.distance(p) <= q.straal().max(0.5));
    let joined = join_end.or(join_start).map(|j| j.0).or_else(|| {
        nets.iter().position(|g| pts[1..pts.len() - 1].windows(2).any(|pair| {
            let (Some(a), Some(b)) = (existing(pair[0], g), existing(pair[1], g)) else { return false };
            g.net.leidingen.iter().any(|l| same_connection(&ctx, l, o.stelsel, a, b))
        }))
    });
    let (mut g, old) = match joined {
        Some(n) => {
            let g = nets.remove(n);
            let old = g.handles.clone();
            (g, old)
        }
        None => {
            let naam = o.naam.clone().unwrap_or_else(|| next_name(&nets));
            if nets.iter().any(|g| g.net.naam == naam) {
                return Err(t!("er is al een riool {}: kies een andere NAAM= of werk het bij met CIV_SEWER_UPDATE", "there is already a sewer {}: choose another NAAM= or update it with CIV_SEWER_UPDATE", naam));
            }
            (Gelezen::new(Net { naam, ..Net::default() }, o.referentie, Vec::new()), Vec::new())
        }
    };
    g.without_doubles()?;
    let netnr = net_number(&g.net.naam).unwrap_or(nets.len() + 1) as u64;
    let dn = o.dn.unwrap_or_else(|| standaard_diameter(o.stelsel));
    let mat = o.materiaal.unwrap_or_else(|| standaard_materiaal(dn));
    let maat = o.put.unwrap_or_else(|| standaard_put(dn));
    let first_new = g.net.putten.len();
    let first_new_pipe = g.net.leidingen.len();
    let start = o.putnr.clone().unwrap_or_else(|| next_putnr(&g.net, &nets, netnr));
    let n_new = pts.iter().filter(|p| joined.is_none() || existing(**p, &g).is_none()).count();
    let taken: HashSet<String> = g.net.putten.iter().map(|p| p.naam.clone()).collect();
    let mut names = putnummers(&start, n_new + taken.len()).into_iter().filter(|n| !taken.contains(n)).collect::<Vec<_>>().into_iter();
    let mut idx = Vec::with_capacity(pts.len());
    for p in &pts {
        let found = if joined.is_some() { existing(*p, &g) } else { None };
        match found {
            Some(i) => idx.push(i),
            None => {
                let name = names.next().ok_or(tr("te weinig putnummers", "too few manhole numbers"))?;
                g.net.putten.push(Put::new(name, *p, o.stelsel, Some(maat)));
                g.put_handles.push(None);
                idx.push(g.net.putten.len() - 1);
            }
        }
    }
    if joined.is_some() {
        idx.dedup();
        existing_run(&ctx, &doc, &g, &idx, o.stelsel)?;
    }
    if joined.is_some() && o.naam.as_ref().is_some_and(|n| *n != g.net.naam) {
        return Err(t!("het riool sluit aan op {}: laat NAAM= weg of kies een begin- en eindpunt los van andere putten", "the sewer joins {}: leave out NAAM= or start and end away from other manholes", g.net.naam));
    }
    let as_existing = opt.nlcs.status == nlcs::Status::B;
    let starts_at_a_new_manhole = idx[0] >= first_new;
    if let (Some(b), true) = (o.bob, starts_at_a_new_manhole) {
        g.net.putten[idx[0]].bob_vast = Some(b);
    }
    for w in idx.windows(2) {
        if w[0] == w[1] {
            continue;
        }
        let mut l = Leiding::new(w[0], w[1], dn, mat, o.stelsel);
        if let Some(c) = o.dekking {
            l.dekking_min = c;
        }
        if let Some(s) = o.verhang {
            l.verhang_min = s;
        }
        if as_existing && g.net.leidingen.len() == first_new_pipe {
            l.bob_gegeven[0] = o.bob;
        }
        g.net.leidingen.push(l);
        g.leiding_handles.push(None);
        g.verhang_auto.push(o.verhang.is_none());
    }
    progress(t!("Maaiveld langs {} …", "Ground level along {} …", g.net.naam));
    let mut ground = Grond::new(&ctx, &Terrains::of(&doc), &g)?;
    let step = opt.step.max(0.5);
    let mut warnings = ground.recalculate(&mut g.net, step)?;
    match ground.unread_for(&g.net) {
        Ok(note) => warnings.extend(note.filter(|_| joined.is_some())),
        Err(why) if joined.is_some() => return Err(why),
        Err(_) => return Err(t!("geen maaiveld langs het riool: {}", "no ground level along the sewer: {}", ground.error())),
    }
    if g.net.putten.iter().any(|p| p.maaiveld.is_none()) && g.net.leidingen.iter().all(|l| l.grond.is_empty()) {
        return Err(t!("geen maaiveld langs het riool: {}", "no ground level along the sewer: {}", ground.error()));
    }
    warnings.extend(ground.other_ground(&g));
    warnings.extend(g.net.bereken()?);
    warnings.extend(ground.design_elsewhere(&g.net).map(|(_, why)| why));
    if as_existing {
        for l in &mut g.net.leidingen[first_new_pipe..] {
            l.count_as_existing(l.bob_gegeven[0].is_some());
        }
        g.net.putten[first_new..].iter_mut().for_each(Put::count_as_existing);
    }
    let label = g.net.naam.clone();
    if o.bob.is_some() && !as_existing && !starts_at_a_new_manhole {
        warnings.push(t!(
            "BOB= is niet gebruikt, want put {0} stond er al: geef die met CIV_SEWER_UPDATE RIOOL={1} PUTNR={0} BOB=<m>",
            "BOB= was not used, because manhole {0} was already there: give it with CIV_SEWER_UPDATE RIOOL={1} PUTNR={0} BOB=<m>",
            g.net.putten[idx[0]].naam, api::quoted(&label)
        ));
    }
    warnings.extend(ends_too_low(&g.net, &other_sewers(&doc, &ctx, &nets, &label, &HeightReference::nap().into())));
    let originals = original_layers(&doc, old)?;
    let (handles, puts, pipes) = write_net(&ctx, &g, opt.point_labels, joined.map(|_| originals.as_slice()), &label)?;
    ground.note_source();
    note_net(&ctx, &g.net, &puts, &pipes, &warnings, &ground.label());
    api::note("aangesloten", joined.is_some());
    let moved = g.net.moved();
    api::note("bob_verschoven", moved_data(&g.net.naam, &moved).collect::<Vec<_>>());
    let what = if joined.is_some() { t!("aangesloten op {}", "joined to {}", g.net.naam) } else { g.net.naam.clone() };
    let mut msg = t!(
        "{} ({}, {}): {} — maaiveld {}; {} elementen.",
        "{} ({}, {}): {} — ground level {}; {} entities.",
        what,
        g.net.stelsel().label(),
        Leiding::new(0, 0, dn, mat, o.stelsel).label(),
        summary(&g.net),
        ground.label(),
        handles.len()
    ) + &moved_text(&moved);
    if as_existing {
        msg.push_str(&t!(
            " Getekend als bestaand riool: het wordt niet opnieuw gelegd, en de berekende hoogten gelden als schatting. Geef een gemeten hoogte met CIV_SEWER_UPDATE RIOOL={} PUTNR=<put> BOB=<m>. Is het toch een ontwerp, geef dan CIV_SEWER_UPDATE RIOOL={} STATUS=N.",
            " Drawn as an existing sewer: it is not laid again, and the calculated levels count as estimates. Give a measured level with CIV_SEWER_UPDATE RIOOL={} PUTNR=<manhole> BOB=<m>. If it is a design after all, give CIV_SEWER_UPDATE RIOOL={} STATUS=N.",
            api::quoted(&g.net.naam), api::quoted(&g.net.naam)
        ));
    }
    if !warnings.is_empty() {
        msg.push_str(&t!(" Let op: {}.", " Note: {}.", warnings.join("; ")));
    }
    Ok(msg)
}

#[derive(Clone, Debug, Default)]
pub struct Wijziging {
    pub put: Option<String>,
    pub leiding: Option<String>,
    pub traject: Option<String>,
    pub dn: Option<f64>,
    pub materiaal: Option<Materiaal>,
    pub stelsel: Option<Stelsel>,
    pub dekking: Option<f64>,
    pub verhang: Option<f64>,
    pub bob: Option<Option<f64>>,
    pub maaiveld: Option<Option<f64>>,
    pub maat: Option<[f64; 2]>,
    pub referentie: Option<Referentie>,
    pub invoegen: Option<XY>,
    pub labels_given: bool,
    pub status: Option<nlcs::Status>,
}

pub const BIJWERKEN_ARGS: &[&str] = &["RIOOL", "PUTNR", "LEIDING", "TRAJECT", "DIAMETER", "MATERIAAL", "STELSEL", "DEKKING", "VERHANG", "BOB", "MAAIVELD", "PUT", "INVOEGEN", "REFERENTIE"];

impl Wijziging {
    pub fn from_args(a: &api::Args) -> Result<Wijziging, String> {
        let level = |k: &str| -> Result<Option<Option<f64>>, String> {
            match a.str(k) {
                None => Ok(None),
                Some(s) if s.eq_ignore_ascii_case("auto") => Ok(Some(None)),
                Some(_) => Ok(Some(a.f64(k)?)),
            }
        };
        let status = a.str("STATUS").and_then(|s| nlcs::Status::from_code(&s.to_ascii_uppercase()));
        if a.str("TRAJECT").is_some() && (a.str("RIOOL").is_none() || matches!(status, Some(nlcs::Status::B | nlcs::Status::N)) || ["LEIDING", "PUTNR", "INVOEGEN", "PUT", "BOB", "MAAIVELD", "REFERENTIE", "STELSEL"].iter().any(|key| a.str(key).is_some())) {
            return Err(tr(
                "Geef bij TRAJECT= het RIOOL= en alleen DIAMETER=, MATERIAAL=, DEKKING= of VERHANG=.",
                "With TRAJECT= give RIOOL= and only DIAMETER=, MATERIAAL=, DEKKING= or VERHANG=."
            ).into());
        }
        Ok(Wijziging {
            traject: a.str("TRAJECT").map(str::to_string),
            put: a.str("PUTNR").map(str::to_string),
            leiding: a.str("LEIDING").map(str::to_string),
            dn: a.f64("DIAMETER")?,
            materiaal: a.str("MATERIAAL").map(|s| Materiaal::parse(s).ok_or(tr("MATERIAAL: beton, PVC, PP, PE of gres", "MATERIAAL: beton (concrete), PVC, PP, PE or gres (vitrified clay)"))).transpose()?,
            stelsel: a.str("STELSEL").map(|s| Stelsel::parse(s).filter(|s| s.can_be_designed()).ok_or(tr("STELSEL: DWA, HWA, GWA of ITR", "STELSEL: DWA, HWA, GWA or ITR"))).transpose()?,
            dekking: a.f64("DEKKING")?,
            verhang: a.str("VERHANG").map(parse_verhang).transpose()?,
            bob: level("BOB")?,
            maaiveld: level("MAAIVELD")?,
            maat: a.str("PUT").map(parse_maat).transpose()?,
            referentie: a.str("REFERENTIE").map(|s| Referentie::parse(s).ok_or(tr("REFERENTIE: AUTO, ONTWERP of AHN", "REFERENTIE: AUTO, ONTWERP or AHN"))).transpose()?,
            labels_given: a.str("LABELS").is_some(),
            invoegen: match a.points("INVOEGEN")?.as_deref() {
                None => None,
                Some([at]) => Some(*at),
                Some(_) => return Err(tr("Geef één punt met INVOEGEN=x,y.", "Give one point with INVOEGEN=x,y.").into()),
            },
            status,
        })
    }

    fn is_empty(&self) -> bool {
        self.status.is_none() && self.put.is_none() && self.leiding.is_none() && self.traject.is_none() && self.dn.is_none() && self.materiaal.is_none() && self.stelsel.is_none() && self.dekking.is_none() && self.verhang.is_none() && self.bob.is_none() && self.maaiveld.is_none() && self.maat.is_none() && self.referentie.is_none() && self.invoegen.is_none()
    }
}

fn keeps_its_levels(net: &Net, i: usize) -> String {
    let why = if net.leidingen[i].bestaand { tr("bestaand", "existing") } else { tr("leiding onder druk", "pipe under pressure") };
    t!("leiding {} houdt haar BOB ({})", "pipe {} keeps its inverts ({})", net.naam_leiding(i), why)
}

fn fix_invert(net: &mut Net, put: usize, level: Option<f64>, named: Option<&[usize]>) -> Result<Vec<String>, String> {
    let name = net.putten[put].naam.clone();
    let named_here: Option<Vec<usize>> = named.map(|pipes| pipes.iter().copied().filter(|i| [net.leidingen[*i].van, net.leidingen[*i].naar].contains(&put)).collect());
    if let Some(elsewhere) = named.filter(|_| named_here.as_ref().is_some_and(Vec::is_empty)) {
        return Err(t!("leiding {} begint of eindigt niet bij put {}", "pipe {} does not start or end at manhole {}", net.naam_leiding(elsewhere[0]), name));
    }
    let active_design = |i: &usize| !net.leidingen[*i].bestaand && !net.leidingen[*i].marked_for_removal();
    let design_is_named = named_here.as_ref().is_some_and(|here| here.iter().any(active_design));
    let is_meant = |i: &usize| match &named_here {
        Some(here) => here.contains(i) || design_is_named && active_design(i),
        None => !net.leidingen[*i].marked_for_removal(),
    };
    let (pressed, by_gravity): (Vec<usize>, Vec<usize>) = net.outgoing(put).filter(is_meant).partition(|i| net.leidingen[*i].stelsel.flows_under_pressure());
    let open_starts: Vec<usize> = by_gravity.iter().copied().filter(|i| net.leidingen[*i].bestaand && (net.leidingen[*i].estimated()[0] || net.leidingen[*i].bob_van.is_none())).collect();
    let open_ends: Vec<usize> = net
        .incoming_by_gravity(put)
        .filter(is_meant)
        .filter(|i| net.leidingen[*i].bestaand)
        .filter(|i| net.leidingen[*i].estimated()[1] || by_gravity.is_empty() && (net.leidingen[*i].bob_naar.is_none() || named_here.is_some()))
        .collect();
    if level.is_some() && by_gravity.is_empty() && open_ends.is_empty() {
        if named.is_none() && net.outgoing(put).any(|i| net.leidingen[i].marked_for_removal() && !net.leidingen[i].stelsel.flows_under_pressure()) {
            return Err(t!(
                "Bij put {} beginnen alleen te verwijderen vrijvervalleidingen. Geef ook LEIDING=<volgnummer> om er een te wijzigen.",
                "Only gravity pipes marked for removal start at manhole {}. Include LEIDING=<number> to edit one.",
                name
            ));
        }
        return Err(t!(
            "BOB= legt de leiding die onder vrij verval bij een put begint, en bij put {} begint er geen: geef de put waar de leiding begint",
            "BOB= lays the gravity pipe that starts at a manhole, and none starts at manhole {}: give the manhole where the pipe starts",
            name
        ));
    }
    let start_is_certain = by_gravity.len() == 1;
    let end_is_certain = by_gravity.is_empty() && net.incoming_by_gravity(put).filter(is_meant).filter(|i| net.leidingen[*i].bestaand).count() == 1;
    let (mut measured, mut estimated) = (Vec::new(), Vec::new());
    if level.is_some() {
        for (i, end, certain) in open_starts.iter().map(|i| (*i, 0, start_is_certain)).chain(open_ends.iter().map(|i| (*i, 1, end_is_certain))) {
            let l = &mut net.leidingen[i];
            *(if end == 0 { &mut l.bob_van } else { &mut l.bob_naar }) = level;
            l.bob_geschat[end] = !certain;
            l.existing_by_status &= !certain;
            if certain { &mut measured } else { &mut estimated }.push(i);
        }
    }
    let becomes_a_design = |i: &usize| level.is_some() && !open_starts.contains(i) && !same(net.leidingen[*i].bob_van, level, SAME_LEVEL_M);
    let lays_a_design = by_gravity.iter().any(|i| !net.leidingen[*i].marked_for_removal() && (!net.leidingen[*i].bestaand || becomes_a_design(i)));
    let was = net.putten[put].bob_vast;
    if named_here.is_none() || lays_a_design {
        net.putten[put].bob_vast = level;
    }
    let mut kept = pressed;
    for i in by_gravity {
        if level.is_some() && open_starts.contains(&i) {
            continue;
        }
        let meets_an_existing_pipe = net.outgoing(net.leidingen[i].naar).map(|k| &net.leidingen[k]).any(|onward| onward.bestaand && !onward.marked_for_removal() && onward.bob_van.is_some() && same(onward.bob_van, net.leidingen[i].bob_naar, SAME_LEVEL_M));
        let l = &mut net.leidingen[i];
        match level {
            Some(z) if l.bestaand && !same(l.bob_van, level, SAME_LEVEL_M) => {
                l.bestaand = false;
                l.keeps_its_end = l.bob_naar.is_some_and(|end| end < z);
            }
            Some(z) if l.keeps_its_end => l.keeps_its_end = l.bob_naar.is_some_and(|end| end < z),
            None if l.keeps_its_end => l.keeps_its_end = false,
            Some(z) if !l.bestaand && meets_an_existing_pipe => l.bob_gegeven = [level, l.bob_naar.filter(|end| *end < z)],
            None if l.bestaand => kept.push(i),
            _ if !l.marked_for_removal() && was.is_none_or(|z| level.map(m) == Some(m(z))) => continue,
            _ => {}
        }
        if l.marked_for_removal() && !l.bestaand {
            l.bob_van = level;
        }
        if let Some(drawn) = &mut l.drawn {
            drawn.lay_again = true;
        }
    }
    let mut done = vec![t!("put {}: BOB {}", "manhole {}: invert {}", name, level.map(|v| nap(v, 2)).unwrap_or_else(|| tr("automatisch", "automatic").into()))];
    let names = |pipes: Vec<usize>| pipes.into_iter().map(|i| net.naam_leiding(i)).collect::<Vec<_>>().join(", ");
    if !measured.is_empty() {
        done.push(t!("als gemeten bij bestaande leiding {}", "as measured at existing pipe {}", names(measured)));
    }
    if !estimated.is_empty() {
        done.push(t!(
            "als schatting bij bestaande leiding(en) {}: is hij daar gemeten, geef dan ook LEIDING=<leiding>",
            "as an estimate at existing pipe(s) {}: if it was measured there, give LEIDING=<pipe> too",
            names(estimated)
        ));
    }
    done.extend(kept.into_iter().map(|i| keeps_its_levels(net, i)));
    Ok(done)
}

fn apply(ctx: &Ctx, g: &mut Gelezen, w: &Wijziging) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let net = &mut g.net;
    let numbers = net.pipe_numbers();
    let pipe_choices = |net: &Net, found: &[usize]| {
        found.iter().map(|&i| {
            let l = &net.leidingen[i];
            let status = drawn_status(ctx, l.bestaand, l.layer_status);
            format!("LEIDING={} ({} {} {} {})", numbers[i], net.naam_leiding(i), l.stelsel.code(), status.code(), l.label())
        }).collect::<Vec<_>>().join("; ")
    };
    let mut pipes: Vec<usize> = match (&w.traject, &w.leiding) {
        (Some(route), _) => design_route(ctx, net, &g.leiding_handles, route)?,
        (_, Some(s)) => {
            let by_number = s.parse::<usize>().ok().and_then(|n| numbers.iter().position(|&v| v == n));
            let found = if let Some(i) = by_number {
                vec![i]
            } else {
                (0..net.leidingen.len()).filter(|&i| {
                    net.naam_leiding(i).eq_ignore_ascii_case(s) || net.putten[net.leidingen[i].van].naam.eq_ignore_ascii_case(s)
                }).collect()
            };
            if found.is_empty() {
                return Err(t!("LEIDING: geen leiding {} in {} (gebruik van-naar, bijv. P101-P102, of het volgnummer)", "LEIDING: no pipe {} in {} (use from-to, e.g. P101-P102, or its number)", s, net.naam));
            }
            if found.len() > 1 {
                let choices = pipe_choices(net, &found);
                return Err(t!("LEIDING={} wijst meerdere leidingen aan. Kies één volgnummer: {}.", "LEIDING={} matches multiple pipes. Choose one number: {}.", s, choices));
            }
            found
        }
        _ => Vec::new(),
    };
    let needs_pipe = w.dn.is_some() || w.materiaal.is_some() || w.dekking.is_some() || w.verhang.is_some();
    let sets_a_pipe = needs_pipe || w.stelsel.is_some();
    let put = if let Some(at) = w.invoegen.map(|p| ctx.metric(p)) {
        if sets_a_pipe {
            return Err(tr(
                "Voeg de put eerst in met INVOEGEN=x,y zonder leidingeigenschappen. Wijzig daarna elk gewenst deel met LEIDING=.",
                "Insert the manhole first with INVOEGEN=x,y without pipe properties. Then use LEIDING= to change each part you want to edit."
            ).into());
        }
        if w.status.is_some() {
            return Err(tr("Voeg eerst de put in. Geef STATUS= daarna met PUTNR=.", "Insert the manhole first. Then give STATUS= with PUTNR=.").into());
        }
        let selected = pipes.pop();
        let mut candidates = Vec::new();
        for i in 0..net.leidingen.len() {
            if selected.is_some_and(|j| i != j) {
                continue;
            }
            let route = net.route(i);
            let len = route.length();
            if len < 1e-6 {
                continue;
            }
            let nearest = route.nearest(at);
            if nearest.along > 0.01 * len && nearest.along < 0.99 * len {
                candidates.push((nearest.away, i, nearest.along));
            }
        }
        let best = candidates.iter().copied().min_by(|a, b| a.0.total_cmp(&b.0));
        if selected.is_some() && best.is_none_or(|(d, _, _)| d > 5.0) {
            return Err(tr("Geef met INVOEGEN=x,y een punt op de gekozen leiding.", "Give a point on the selected pipe with INVOEGEN=x,y.").into());
        }
        let (d, i, along) = best.ok_or(tr("INVOEGEN: geen leiding om een put in te zetten", "INVOEGEN: no pipe to put a manhole in"))?;
        if d > 5.0 {
            return Err(t!("INVOEGEN: de dichtstbijzijnde leiding ligt {} m verderop", "INVOEGEN: the nearest pipe is {} m away", dec(d, 1)));
        }
        let nearest: Vec<_> = candidates.iter().filter(|(distance, _, _)| *distance <= d + 1e-6).map(|&(_, i, _)| i).collect();
        if nearest.len() > 1 {
            return Err(t!(
                "INVOEGEN: meerdere leidingen liggen even dichtbij. Kies één volgnummer: {}.",
                "INVOEGEN: several pipes are equally close. Choose one number: {}.",
                pipe_choices(net, &nearest)
            ));
        }
        let l = net.leidingen[i].clone();
        let route = net.route(i);
        let xy = route.at(along);
        let name = if let Some(n) = &w.put {
            if n.trim().is_empty() || net.putten.iter().any(|p| p.naam == *n) {
                return Err(t!("Geef met PUTNR= een nieuw putnummer voor {} of laat PUTNR= weg.", "Give a new manhole number for {} with PUTNR= or omit PUTNR=.", net.naam));
            }
            n.clone()
        } else {
            let base = net.putten[l.van].naam.clone();
            (1..).map(|k| format!("{base}.{k}")).find(|n| !net.putten.iter().any(|p| p.naam == *n)).unwrap()
        };
        if let Some(level) = w.bob.filter(|_| l.marked_for_removal() && !l.stelsel.flows_under_pressure()) {
            let args = api::Args::of_a_line(ctx.opt.typed.as_deref().unwrap_or_default());
            let insert = args.spelled_without(&["BOB", "RIOOL"]);
            let sewer = api::quoted(&net.naam);
            let put = api::quoted(&name);
            let pipe = api::quoted(&format!("{name}-{}", net.putten[l.naar].naam));
            let bob = level.map_or_else(|| "AUTO".into(), |z| z.to_string());
            return Err(t!(
                "Deze leiding is gemarkeerd voor verwijdering. Voeg eerst de put in en geef daarna de BOB van de uitgaande leiding.\nCIV_SEWER_UPDATE RIOOL={0} {1}\nCIV_SEWER_UPDATE RIOOL={0} PUTNR={2} LEIDING={3} BOB={4}",
                "This pipe is marked for removal. Insert the manhole first, then set the outgoing invert.\nCIV_SEWER_UPDATE RIOOL={0} {1}\nCIV_SEWER_UPDATE RIOOL={0} PUTNR={2} LEIDING={3} BOB={4}",
                sewer, insert, put, pipe, bob
            ));
        }
        let up = &net.putten[l.van];
        let mut p = Put::new(name.clone(), xy, l.stelsel, up.maat.or(Some(standaard_put(l.dn))));
        p.bestaand = false;
        net.putten.push(p);
        g.put_handles.push(None);
        let new = net.putten.len() - 1;
        let len = route.length();
        let between = l.bob_at(along, len);
        let [before, after] = route.bends_split_at(along);
        let whole = format!("{} (LEIDING={})", net.naam_leiding(i), numbers[i]);
        let part = |van, naar, bends, bob_van, bob_naar, bob_geschat, length, supply| {
            let drawn = Option::zip(bob_van, bob_naar).map(|bobs| Drawn { supply, named: selected.is_some(), ..Drawn::new(bobs, length) });
            Leiding { van, naar, bends, bob_van, bob_naar, bob_geschat, keeps_its_end: false, drawn, source: None, stands_for: l.sources(), ..l.clone() }
        };
        let [start_estimated, end_estimated] = l.bob_geschat;
        net.leidingen[i] = part(l.van, new, before, l.bob_van, between, [start_estimated, true], along, net.supply(i));
        net.leidingen.push(Leiding { number: None, keeps_its_end: l.keeps_its_end, ..part(new, l.naar, after, between, l.bob_naar, [true, end_estimated], len - along, between) });
        g.leiding_handles.push(None);
        let auto = g.verhang_auto.get(i).copied().unwrap_or(true);
        g.verhang_auto.push(auto);
        done.push(if l.bestaand {
            t!(
                "nieuwe put {} ingevoegd in bestaande leiding {}: beide delen blijven bestaand, met BOB {} en {} aan de einden; de BOB bij {} ({}) is daartussen geschat",
                "new manhole {} inserted in existing pipe {}: both parts stay existing, with inverts {} and {} at the ends; the invert at {} ({}) is estimated in between",
                name, whole, known_level(l.bob_van), known_level(l.bob_naar), name, known_level(between)
            )
        } else {
            t!("put {} ingevoegd in leiding {}", "manhole {} inserted in pipe {}", name, whole)
        });
        Some(new)
    } else if let Some(n) = &w.put {
        Some(net.putten.iter().position(|p| p.naam == *n).ok_or_else(|| t!("PUTNR: geen put {} in {}", "PUTNR: no manhole {} in {}", n, net.naam))?)
    } else {
        None
    };
    let needs_manhole = w.bob.is_some() || w.maaiveld.is_some();
    match (put, pipes.as_slice()) {
        (Some(p), []) if needs_pipe => {
            let args = api::Args::of_a_line(ctx.opt.typed.as_deref().unwrap_or_default());
            let properties = api::spelled(&args.only(&["DIAMETER", "MATERIAAL", "VERHANG", "DEKKING"]));
            let name = api::quoted(&net.putten[p].naam);
            let mut connected: Vec<_> = net.incoming(p).chain(net.outgoing(p)).collect();
            connected.sort_by_key(|&i| numbers[i]);
            if connected.is_empty() {
                return Err(t!("{} hoort bij een leiding. Op put {} sluit geen leiding aan. Niets gewijzigd.", "{} applies to a pipe. No pipe connects to manhole {}. Nothing changed.", properties, name));
            }
            let mut why = t!(
                "{} hoort bij een leiding. PUTNR={} kiest alleen de put. Niets gewijzigd. Kies één leiding uit {}.",
                "{} applies to a pipe. PUTNR={} selects only the manhole. Nothing changed. Choose one pipe from {}.",
                properties, name, pipe_choices(net, &connected)
            );
            if connected.iter().any(|&i| net.leidingen[i].bestaand) {
                why.push_str(tr(" Een bestaande leiding wordt bij deze wijziging een ontwerpleiding.", " Editing an existing pipe here turns it into a design pipe."));
            }
            let separate = api::spelled(&args.only(&["STATUS", "STELSEL", "BOB"]));
            if !separate.is_empty() {
                why.push_str(&t!(" Geef {} apart voor de put.", " Set {} separately for the manhole.", separate));
            }
            let changes = args.spelled_without(&["RIOOL", "STATUS", "STELSEL", "BOB"]);
            let sewer = api::quoted(&net.naam);
            for i in connected {
                why.push_str(&format!("\nCIV_SEWER_UPDATE RIOOL={sewer} LEIDING={} {changes}", numbers[i]));
            }
            return Err(why);
        }
        (None, selected) if needs_manhole => {
            let args = api::Args::of_a_line(ctx.opt.typed.as_deref().unwrap_or_default());
            let levels = api::spelled(&args.only(&["BOB", "MAAIVELD"]));
            let mut why = t!(
                "{} hoort bij één put. Geef het putnummer met PUTNR=. Niets gewijzigd.",
                "{} applies to one manhole. Give its number with PUTNR=. Nothing changed.",
                levels
            );
            let &[i] = selected else { return Err(why) };
            let l = &net.leidingen[i];
            if w.bob.is_some() && l.stelsel.flows_under_pressure() {
                why.push_str(tr(" BOB= vereist een vrijvervalleiding.", " BOB= requires a gravity pipe."));
                return Err(why);
            }
            let separate = api::spelled(&args.only(&["STATUS", "STELSEL", "PUT"]));
            if !separate.is_empty() {
                why.push_str(&t!(" Geef {} apart met LEIDING={}.", " Set {} separately with LEIDING={}.", separate, numbers[i]));
            }
            let changes = args.spelled_without(&["RIOOL", "LEIDING", "STATUS", "STELSEL", "PUT"]);
            let sewer = api::quoted(&net.naam);
            for p in std::iter::once(l.van).chain(w.bob.is_none().then_some(l.naar)) {
                let name = api::quoted(&net.putten[p].naam);
                why.push_str(&format!("\nCIV_SEWER_UPDATE RIOOL={sewer} LEIDING={} PUTNR={name} {changes}", numbers[i]));
            }
            return Err(why);
        }
        _ => {}
    }
    let previous = w.status.map(|_| {
        net.leidingen.iter().map(|l| (l.stelsel, l.layer_status, l.bestaand)).collect::<Vec<_>>()
    });
    if let Some(status) = w.status.filter(|_| w.traject.is_none()) {
        let pipe = pipes.first().copied();
        done.extend(net.give_status(status, pipe, put)?);
    }
    let whole = put.is_none() && w.leiding.is_none() && w.traject.is_none();
    let mut existing = Vec::new();
    let mut removed = 0;
    for (i, l) in net.leidingen.iter().enumerate() {
        if whole && l.marked_for_removal() {
            removed += 1;
        } else if l.bestaand {
            existing.push(i);
        } else if whole {
            pipes.push(i);
        }
    }
    for &i in &pipes {
        if net.leidingen[i].bestaand && (w.traject.is_some() || sets_a_pipe && w.status.is_some()) {
            return Err(t!("{} is bestaand. Wijzig de status en de leidingeigenschappen apart met LEIDING=.", "{} is existing. Change its status and pipe properties separately with LEIDING=.", net.naam_leiding(i)));
        }
        let l = &mut net.leidingen[i];
        let laid_by = |l: &Leiding| (l.dn, l.vorm.clone(), l.materiaal, m(l.dekking_min), format!("{:.6}", l.verhang_min));
        let before = laid_by(l);
        if let Some(d) = w.dn {
            l.dn = d;
            l.vorm = None;
            if g.verhang_auto.get(i).copied().unwrap_or(true) && w.verhang.is_none() {
                l.verhang_min = min_verhang(d);
            }
        }
        if let Some(mat) = w.materiaal {
            l.materiaal = mat;
        }
        let system_was_missing = !l.stelsel.is_given();
        if let Some(s) = w.stelsel {
            l.give_system(s);
        }
        if let Some(c) = w.dekking {
            l.dekking_min = c;
        }
        if let Some(s) = w.verhang {
            l.verhang_min = s;
            if let Some(a) = g.verhang_auto.get_mut(i) {
                *a = false;
            }
        }
        if w.dn.is_some() || w.materiaal.is_some() || w.stelsel.is_some() && !system_was_missing || w.dekking.is_some() || w.verhang.is_some() {
            l.bestaand = false;
        }
        let changed = laid_by(l) != before;
        l.keeps_its_end &= !changed;
        if let Some(drawn) = &mut l.drawn {
            drawn.named = w.leiding.is_some() || w.traject.is_some();
            drawn.lay_again = changed || w.leiding.is_some() && w.status.is_none() || w.traject.is_some();
        }
    }
    if let Some(previous) = previous {
        let mut routes = HashMap::new();
        for (i, l) in net.leidingen.iter().enumerate() {
            let route = (l.stelsel, l.van.min(l.naar), l.van.max(l.naar), l.layer_status.map(|s| s.code()));
            let (system, status, existing) = previous[i];
            let design = (!existing || !l.bestaand).then_some((system, status));
            if routes.insert(route, design).is_some_and(|old| old != design) {
                return Err(t!(
                    "In {} zouden meerdere {}-leidingen tussen dezelfde putten {} dezelfde status krijgen. Niets gewijzigd.",
                    "This would leave {} with multiple {} pipes of the same status between manholes {}. Nothing changed.",
                    net.naam, l.stelsel.code(), net.naam_leiding(i)
                ));
            }
        }
    }
    if w.leiding.is_some() && w.status.is_none() && pipes.len() == 1 {
        done.push(t!("gekozen leiding {}", "selected pipe {}", net.naam_leiding(pipes[0])));
    } else if !pipes.is_empty() && sets_a_pipe {
        done.push(t!("{} leiding(en) aangepast", "{} pipe(s) changed", pipes.len()));
    }
    if let Some(s) = w.stelsel.filter(|_| !pipes.is_empty()) {
        done.push(t!("stelsel leiding(en): {}", "pipe system: {}", s.code()));
    }
    if sets_a_pipe && put.is_none() && w.leiding.is_none() && !existing.is_empty() {
        done.push(t!(
            "{} bestaande leiding(en) niet aangepast: noem er een met LEIDING= om die te wijzigen",
            "{} existing pipe(s) not changed: name one with LEIDING= to change it",
            existing.len()
        ));
    }
    if sets_a_pipe && removed > 0 {
        done.push(t!(
            "{} te verwijderen leiding(en) niet aangepast: geef het volgnummer met LEIDING= om er een te wijzigen",
            "{} pipe(s) marked for removal left unchanged: give a pipe number with LEIDING= to edit one",
            removed
        ));
    }
    if w.leiding.is_some() && !sets_a_pipe && w.bob.is_none() {
        done.extend(pipes.iter().filter(|i| existing.contains(i)).map(|&i| keeps_its_levels(net, i)));
    }
    match put {
        Some(p) => {
            if let Some(b) = w.bob {
                done.extend(fix_invert(net, p, b, (!pipes.is_empty()).then_some(&pipes))?);
            }
            let pt = &mut net.putten[p];
            if let Some(z) = w.maaiveld {
                pt.maaiveld_vast = z.is_some();
                pt.maaiveld_referentie = HeightReference::default();
                if z.is_some() {
                    pt.maaiveld = z;
                }
                done.push(t!("put {}: maaiveld {}", "manhole {}: ground level {}", pt.naam, z.map(|v| nap(v, 2)).unwrap_or_else(|| tr("uit TIN/AHN", "from the TIN or height source").into())));
            }
            if let Some(mt) = w.maat {
                pt.maat = Some(mt);
                done.push(t!("put {}: afmeting {}", "manhole {}: size {}", pt.naam, pt.maat_text()));
            }
            if let Some(s) = w.stelsel {
                pt.stelsel = s;
                done.push(t!("put {}: stelsel {}", "manhole {}: system {}", pt.naam, s.code()));
            }
        }
        None => {
            if w.maat.is_some() || w.stelsel.is_some() {
                let follow = w.stelsel.map(|s| net.manholes_following(&pipes, s)).unwrap_or_default();
                let mut changed = Vec::new();
                let (mut design, mut existing, mut removed) = (0, 0, 0);
                for (i, p) in net.putten.iter_mut().enumerate() {
                    let system = w.stelsel.filter(|_| follow.contains(&i));
                    let size = w.maat.filter(|_| whole || pipes.iter().any(|&j| {
                        let l = &net.leidingen[j];
                        l.van == i || l.naar == i
                    }));
                    if !whole && size.is_none() && system.is_none() {
                        continue;
                    }
                    if p.marked_for_removal() {
                        removed += 1;
                        continue;
                    }
                    if p.bestaand {
                        if p.stelsel.is_given() || system.is_none() {
                            existing += 1;
                            continue;
                        }
                        existing += usize::from(size.is_some());
                    } else {
                        if let Some(mt) = size {
                            p.maat = Some(mt);
                        }
                        design += 1;
                    }
                    if let Some(s) = system.filter(|s| *s != p.stelsel) {
                        p.stelsel = s;
                        changed.push(p.naam.clone());
                    }
                }
                if let Some(s) = w.stelsel.filter(|_| !changed.is_empty()) {
                    done.push(t!("putten naar {}: {}", "manholes changed to {}: {}", s.code(), first_few(&changed)));
                }
                if let Some(mt) = w.maat.filter(|_| design > 0) {
                    done.push(t!("{} put(ten): afmeting {}", "{} manhole(s): size {}", design, maat_text(mt)));
                }
                if existing > 0 && w.maat.is_some() {
                    done.push(t!(
                        "afmeting van {} bestaande put(ten) niet aangepast: noem er een met PUTNR= om die te wijzigen",
                        "size unchanged for {} existing manhole(s): name one with PUTNR= to change it",
                        existing
                    ));
                } else if existing > 0 {
                    done.push(t!(
                        "{} bestaande put(ten) niet aangepast: noem er een met PUTNR= om die te wijzigen",
                        "{} existing manhole(s) not changed: name one with PUTNR= to change it",
                        existing
                    ));
                }
                if removed > 0 {
                    done.push(t!(
                        "{} te verwijderen put(ten) niet aangepast: geef het putnummer met PUTNR= om er een te wijzigen",
                        "{} manhole(s) marked for removal left unchanged: give a manhole number with PUTNR= to edit one",
                        removed
                    ));
                }
            }
        }
    }
    done.extend(existing.into_iter().filter(|i| !net.leidingen[*i].bestaand).map(|i| {
        let measured = net.leidingen[i].drawn.as_ref().map(|d| d.bobs).or_else(|| net.leidingen[i].bobs()).map_or_else(|| tr("onbekend", "unknown").into(), |(van, naar)| format!("{} / {}", nap(van, 3), nap(naar, 3)));
        t!("leiding {} is nu ontwerp in plaats van bestaand (gemeten BOB {})", "pipe {} is now design instead of existing (measured invert {})", net.naam_leiding(i), measured)
    }));
    if let Some(r) = w.referentie {
        g.choose_anew = r != Referentie::Ontwerp || g.referentie == Referentie::Ahn;
        g.referentie = r;
        done.push(t!("maaiveld uit {}", "ground level from {}", r.code()));
    }
    Ok(done)
}

fn unit_example(key: &str, value: &str, unit: &str) -> Option<String> {
    let unit = unit.to_ascii_lowercase();
    let joined = format!("{value}{unit}");
    match (key, unit.as_str()) {
        ("OPPERVLAK", "ha" | "m2") if parse_oppervlak(&joined).is_ok() => Some(joined),
        ("VERHANG", "‰") if parse_verhang(&joined).is_ok() => Some(joined),
        ("Q", "l/s") | ("DIAMETER", "mm") | ("BOB", "m") if api::num(value).is_ok() => Some(value.into()),
        ("PUT", "mm") if parse_maat(value).is_ok() => Some(value.into()),
        _ => None,
    }
}

pub fn unexpected_words(line: &str, args: &api::Args) -> Result<String, String> {
    let words = args.words.join(" ");
    let mut why = t!("Onverwacht argument «{}».", "Unexpected argument «{}».", words);
    let tokens = api::split(line);
    let mut full = None;
    let mut rest = BTreeMap::new();
    let mut units = Vec::new();
    for group in tokens[1..].chunk_by(|_, next| !next.contains('=')) {
        let Some((key, value)) = group[0].split_once('=') else { break };
        let key = key.to_ascii_uppercase();
        if key == "RIOOL" {
            if args.str("RIOOL") != Some(value) {
                return Err(why);
            }
            if group.len() > 1 {
                full = Some(format!("{value} {}", group[1..].join(" ")));
            }
        } else if group.len() > 1 {
            let Some(example) = unit_example(&key, value, &group[1..].join(" ")) else {
                return Err(t!("{} Geef {}={} als één argument. Zet een waarde met spaties tussen aanhalingstekens.", "{} Write {}={} as one argument. Quote a value containing spaces.", why, key, value));
            };
            units.push(format!("{key}={example}"));
            rest.insert(key, example);
        } else if key != "ID" {
            rest.insert(key, value.to_owned());
        }
    }
    if !units.is_empty() {
        why = t!("{} Schrijf zonder spatie: {}", "{} Write without a space: {}", why, units.join(" "));
        if full.is_none() {
            return Err(why);
        }
        why.push('.');
    }
    let doc = super::document_without_selection(&["riool"], &[])?;
    let names: BTreeSet<_> = doc.model_space_entities().filter_map(|e| data_value(e, "riool")).collect();
    if let Some(full) = full {
        if let Some(name) = names.iter().find(|name| name.eq_ignore_ascii_case(&full)) {
            let command = format!("{} RIOOL={} {}", tokens[0], api::quoted(name), api::spelled(&rest));
            return Err(t!("{} Zet de rioolnaam tussen aanhalingstekens:\n{}", "{} Quote the sewer name:\n{}", why, command.trim_end()));
        }
    }
    if names.is_empty() {
        return Err(t!("{} Geen riool in de tekening.", "{} No sewer in the drawing.", why));
    }
    let choices = names.iter().map(|name| format!("RIOOL={}", api::quoted(name))).collect::<Vec<_>>().join(", ");
    Err(t!("{} Kies uit: {}.", "{} Choose from: {}.", why, choices))
}

fn meant(ctx: &Ctx, naam: Option<String>) -> Result<Vec<String>, String> {
    if naam.is_some() || bridge::selection()?.is_empty() {
        return Ok(naam.into_iter().collect());
    }
    let nets = lees(&super::document(&["riool"], &[])?, ctx);
    let selected: HashSet<Handle> = bridge::selection()?.into_iter().collect();
    Ok(nets.into_iter().filter(|g| g.handles.iter().any(|h| selected.contains(h))).map(|g| g.net.naam).collect())
}

fn choose(nets: Vec<Gelezen>, names: &[String], all: bool) -> Result<Vec<Gelezen>, String> {
    if nets.is_empty() {
        return Err(tr("geen riool in de tekening: ontwerp er een met CIV_SEWER", "no sewer in the drawing: design one with CIV_SEWER").into());
    }
    let called = |g: &Gelezen, name: &String| g.net.naam.eq_ignore_ascii_case(name);
    if let Some(gone) = names.iter().find(|name| !nets.iter().any(|g| called(g, name))) {
        return Err(t!("geen riool {} in de tekening", "no sewer {} in the drawing", gone));
    }
    if !names.is_empty() {
        return Ok(nets.into_iter().filter(|g| names.iter().any(|name| called(g, name))).collect());
    }
    if nets.len() == 1 || all {
        return Ok(nets);
    }
    let names: Vec<String> = nets.iter().map(|g| g.net.naam.clone()).collect();
    Err(t!("er zijn {} riolen ({}): selecteer er een of geef RIOOL=<naam>", "there are {} sewers ({}): select one or give RIOOL=<name>", names.len(), names.join(", ")))
}

pub fn bijwerken(opt: &super::CivielOptions, naam: Option<String>, w: Wijziging, exaggeration: Option<f64>, progress: &dyn Fn(String)) -> Result<String, String> {
    let mut ctx = Ctx::new(opt)?;
    let targeted = naam.is_some() || !w.is_empty();
    let (_turn, names) = Turn::wait_for_the_sewers_meant(&ctx, naam, tr("Riool bijwerken", "Update sewer"))?;
    let doc = super::document(&["riool", "rioolprofiel", "riooltoets", "tin"], &[])?;
    let mut standing = lees(&doc, &ctx);
    let everything = !targeted && names.is_empty();
    let (existing, nets): (Vec<Gelezen>, Vec<Gelezen>) = standing.iter().cloned().partition(|g| everything && g.is_surveyed());
    let (untouched, changed): (Vec<Gelezen>, Vec<Gelezen>) = existing.into_iter().partition(|g| g.changes_left_in_the_drawing().is_empty());
    let changed: Vec<String> = changed.iter().map(|g| t!("{} (in de tekening gewijzigd: {})", "{} (changed in the drawing: {})", g.net.naam, g.changes_left_in_the_drawing().join("; "))).collect();
    let drawn: Vec<String> = standing.iter().filter(|g| everything && g.is_surveyed() && g.drawn_as_existing()).map(|g| g.net.naam.clone()).collect();
    let untouched: Vec<String> = untouched.into_iter().map(|g| g.net.naam).collect();
    let named: Vec<String> = changed.iter().cloned().chain((!untouched.is_empty()).then(|| first_few(&untouched))).collect();
    let left_alone = (!named.is_empty()).then(|| t!(
        "Bestaand riool is niet bijgewerkt: {}. Wil je het toch bijwerken, selecteer het of geef RIOOL=<naam>.",
        "An existing sewer is not updated: {}. To update it all the same, select it or give RIOOL=<name>.",
        named.join("; ")
    ) + &(!drawn.is_empty()).then(|| t!(
        " Getekend met STATUS=B, telt dus als bestaand en wordt niet opnieuw gelegd: {}. Is het een ontwerp, geef dan RIOOL=<naam> STATUS=N.",
        " Drawn with STATUS=B, so it counts as existing and is not laid again: {}. If it is a design, give RIOOL=<name> STATUS=N.",
        first_few(&drawn)
    )).unwrap_or_default());
    api::note("bestaand_niet_bijgewerkt", changed.into_iter().chain(untouched).collect::<Vec<_>>());
    if let (true, Some(left_alone)) = (nets.is_empty(), &left_alone) {
        return Ok(left_alone.clone());
    }
    let chosen = choose(nets, &names, !targeted)?;
    if chosen.len() > 1 && (w.put.is_some() || w.leiding.is_some() || w.traject.is_some() || w.invoegen.is_some()) {
        return Err(tr("PUTNR=, LEIDING=, TRAJECT= en INVOEGEN= vereisen één riool. Geef een unieke RIOOL=naam (hoofdletters tellen niet mee).", "PUTNR=, LEIDING=, TRAJECT= and INVOEGEN= require one sewer. Give a unique RIOOL= name (case is ignored).").into());
    }
    let mut msgs = Vec::new();
    let mut all_warnings = Vec::new();
    let mut skipped = Vec::new();
    let mut repairs = Vec::new();
    let mut all_moved = Vec::new();
    let mut views = sewer_views(&doc);
    let mut ready = Vec::new();
    let terrains = Terrains::of(&doc);
    for mut g in chosen {
        progress(t!("{} bijwerken …", "Updating {} …", g.net.naam));
        if let Err(why) = g.without_doubles() {
            skipped.push(not_updated(&g.net.naam, &why));
            continue;
        }
        let by_layer = (g.existing_by_layer > 0 && w.status != Some(nlcs::Status::N)).then(|| t!(
            "{} object(en) op een B-laag tellen als bestaand en worden niet opnieuw gelegd (weer ontwerp: STATUS=N)",
            "{} object(s) on a B layer count as existing and are not laid again (design again: STATUS=N)",
            g.existing_by_layer
        ));
        let changed = g.changes();
        let applied = apply(&ctx, &mut g, &w)?;
        ctx.opt.nlcs.status = nlcs::Status::N;
        let changes: Vec<String> = changed.into_iter().chain(by_layer).chain(applied).collect();
        g.changes.clear();
        g.returned.clear();
        let mut ground = Grond::new(&ctx, &terrains, &g)?;
        let mut warnings = match ground.lay_again(&mut g, opt.step.max(0.5)) {
            Ok(warnings) => warnings,
            Err(why) => {
                skipped.push(not_updated(&g.net.naam, &why));
                continue;
            }
        };
        let view = views.remove(&g.net.naam).unwrap_or_default();
        let mut plan = Uit::default();
        let labels = if w.labels_given { opt.point_labels } else { g.has_labels };
        draw_plan(&ctx, &g.net, &g, labels, &mut plan)?;
        for (tag, e) in plan.tags_in_order().into_iter().zip(plan.out.entities_mut()) {
            let (handle, status) = match tag {
                Tag::Leiding(i) => (g.leiding_handles[i], g.net.leidingen[i].layer_status),
                Tag::Put(i) => (g.put_handles[i], g.net.putten[i].layer_status),
                Tag::Overig => continue,
            };
            let Some(old) = handle.and_then(|h| doc.get_entity(h)) else { continue };
            if status.is_none() {
                e.common_mut().layer.clone_from(&old.common().layer);
            }
            if matches!(tag, Tag::Leiding(_)) && w.status.is_some() {
                if let Some((id, source)) = identity_of(old) {
                    e.common_mut().extended_data.add_record(crate::identity::kept(id, source.as_deref()));
                }
            }
        }
        if plan.out.is_empty() {
            return Err(tr("Geen vervangende rioolobjecten om te plaatsen.", "No replacement sewer entities to add.").into());
        }
        let mut profile = Out::default();
        let places: Result<Vec<XY>, String> = view.frames.iter().map(|frame| frame.stands_at(&g.net.naam)).collect();
        let (frames, old_profiles) = match places {
            Ok(places) if !places.is_empty() => (view.frames.into_iter().zip(places).collect(), view.profiles),
            Ok(_) => (Vec::new(), Vec::new()),
            Err(why) => {
                warnings.push(t!("het lengteprofiel is niet opnieuw getekend: {}", "the length profile was not drawn again: {}", why));
                (Vec::new(), Vec::new())
            }
        };
        let profiles = frames.into_iter().try_for_each(|(frame, place)| {
            let path = frame.path(&g.net, |name| g.net.putten.iter().position(|p| p.naam == name), &mut warnings)?;
            let whole = w.status.filter(|_| w.leiding.is_none() && w.put.is_none() && w.traject.is_none());
            draw_profile(&ctx, &g.net, &path, &mut ground, exaggeration.or(frame.exaggeration), Some(place), whole.or(frame.status), &mut profile).map(|_| ())
        });
        if let Err(why) = profiles {
            skipped.push(not_updated(&g.net.naam, &why));
            continue;
        }
        let originals = original_layers(&doc, g.handles.iter().copied().chain(view.checks).chain(old_profiles))?;
        ready.push((g, ground, changes, warnings, plan, profile, originals));
    }
    for (g, ..) in &ready {
        standing.iter_mut().filter(|old| old.net.naam == g.net.naam).for_each(|old| *old = g.clone());
    }
    let gwsw = HeightReference::nap().into();
    for (g, _, _, warnings, ..) in &mut ready {
        warnings.extend(ends_too_low(&g.net, &other_sewers(&doc, &ctx, &standing, &g.net.naam, &gwsw)));
    }
    for (g, ground, changes, warnings, plan, profile, originals) in ready {
        let tags = plan.tags_in_order();
        let mut entities = plan.out.into_entities();
        let plan_len = entities.len();
        entities.extend(profile.into_entities());
        let mut handles = bridge::append_entities(&t!("{} bijwerken", "Update {}", g.net.naam), None, entities, &originals)?;
        let profile_handles = handles.split_off(plan_len);
        let pairs: Vec<_> = tags.into_iter().zip(handles.iter().copied()).collect();
        let (handles, puts, pipes) = index_net(&g, handles, pairs);
        let profile = (!profile_handles.is_empty()).then(|| {
            bridge::index_add("rioolprofiel", &g.net.naam, &profile_handles, true);
            t!("{} elementen", "{} entities", profile_handles.len())
        });
        api::note("elementen", if profile_handles.is_empty() { handles.len() } else { profile_handles.len() });
        ground.note_source();
        note_net(&ctx, &g.net, &puts, &pipes, &warnings, &ground.label());
        api::note("wijzigingen", changes.clone());
        let moved = g.net.moved();
        all_moved.extend(moved_data(&g.net.naam, &moved));
        msgs.push(t!(
            "{} bijgewerkt: {}{}{} — {} elementen.",
            "{} updated: {}{}{} — {} entities.",
            g.net.naam,
            summary(&g.net),
            if changes.is_empty() { String::new() } else { format!("; {}", changes.join(", ")) },
            profile.map(|p| t!("; lengteprofiel opnieuw ({})", "; length profile redrawn ({})", p)).unwrap_or_default(),
            handles.len()
        ) + &moved_text(&moved));
        all_warnings.extend(warnings);
        if w.is_empty() {
            repairs.extend(g.net.replacement_advice(opt));
        }
    }
    if msgs.is_empty() && !skipped.is_empty() {
        return Err(skipped.into_iter().chain(left_alone).collect::<Vec<_>>().join(". "));
    }
    api::note("bob_verschoven", all_moved);
    all_warnings.extend(skipped);
    let mut msg = msgs.join("\n");
    if !all_warnings.is_empty() {
        msg.push_str(&t!(" Let op: {}.", " Note: {}.", all_warnings.join("; ")));
    }
    msg.extend(left_alone.map(|text| format!(" {text}")));
    if !repairs.is_empty() {
        msg = api::with_notes(msg);
        msg.push('\n');
        msg.push_str(&repairs.join("\n"));
        all_warnings.extend(repairs);
        api::note("waarschuwingen", all_warnings);
    }
    Ok(msg)
}

fn draw_profile(ctx: &Ctx, net: &Net, path: &[usize], ground: &mut Grond, exaggeration: Option<f64>, at: Option<XY>, frame_status: Option<nlcs::Status>, out: &mut Out) -> Result<(XY, f64, f64), String> {
    let opt = &ctx.opt;
    let (f, k) = (ctx.f, ctx.k);
    let naam = net.naam.clone();
    let mut puts = vec![net.leidingen[path[0]].van];
    let mut st = vec![0.0];
    for &i in path {
        puts.push(net.leidingen[i].naar);
        st.push(st.last().unwrap() + net.lengte(i));
    }
    let len = *st.last().unwrap();
    let step = opt.step.max(0.25);
    let mut stations: Vec<(f64, Metric)> = Vec::new();
    for (j, &i) in path.iter().enumerate() {
        let route = net.route(i);
        let pl = route.length();
        let n = ((pl / step).ceil() as usize).clamp(1, 2000);
        for q in 0..=n {
            if q == 0 && j > 0 {
                continue;
            }
            let t = q as f64 / n as f64;
            stations.push((st[j] + pl * t, route.at(pl * t)));
        }
    }
    ground.decide(&net.references, |height| {
        for &(_, p) in &stations {
            height(p);
        }
    });
    let samples: Vec<(f64, Option<f64>)> = stations.iter().map(|&(s, p)| (s, ground.height(p))).collect();
    ground.validate(net.references.clone())?;
    if let Some(why) = ground.unread(&net.naam) {
        return Err(why);
    }
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for &i in path {
        let l = &net.leidingen[i];
        for z in [l.bob_van, l.bob_naar].into_iter().flatten() {
            lo = lo.min(z);
            hi = hi.max(z + l.d());
        }
    }
    for z in samples.iter().filter_map(|s| s.1).chain(puts.iter().filter_map(|p| net.putten[*p].maaiveld)) {
        hi = hi.max(z);
        lo = lo.min(z);
    }
    if lo > hi {
        return Err(tr("geen hoogtes voor het lengteprofiel", "no heights for the length profile").into());
    }
    let v = exaggeration.unwrap_or(opt.exaggeration).max(1.0);
    let hstep = nice_step(((hi - lo) / 6.0).max(0.1));
    let base = (lo / hstep).floor() * hstep - hstep;
    let top = (hi / hstep).ceil() * hstep + hstep;
    let rows: [(&str, f64); 6] = [(tr("Putnummer", "Manhole"), 8.0), (tr("Maaiveld (m)", "Ground level (m)"), 14.0), (tr("BOB (m)", "Invert (m)"), 16.0), (tr("Afstand (m)", "Distance (m)"), 14.0), (tr("Lengte, verhang", "Length, slope"), 8.0), (tr("Leiding", "Pipe"), 8.0)];
    let band: f64 = rows.iter().map(|r| r.1).sum::<f64>() * k;
    let head = 42.0 * k;
    let at = match at {
        Some(a) => a,
        None => {
            let size = [head + len * f + 10.0 * k, band + (top - base) * v * f + 20.0 * k];
            let b = net.putten.iter().map(|p| ctx.drawn_at(p.xy)).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
            let area = match &ctx.site {
                Some(s) => {
                    let r = s.drawing_rect(f);
                    [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])]
                }
                None => b,
            };
            let spot = bridge::layout_spot("onder", size, area, 30.0 * k);
            [spot[0] + head, spot[1]]
        }
    };
    let gx = |s: f64| at[0] + s * f;
    let gy = |z: f64| at[1] + band + (z - base) * v * f;
    let status = frame_status.unwrap_or(opt.nlcs.status);
    let frame = ctx.layer_in(status, "AL", "PROFIELBALK", Element::G)?;
    let frame_t = ctx.layer_in(status, "AL", "PROFIELBALK", Element::T)?;
    let ground_l = ctx.layer_in(status, "GW", "MAAIVELD", Element::G)?;
    let tag = record(&[("rioolprofiel", naam.clone()), ("rol", "profiel".into())]);
    let tag = Some(&tag);
    let pl = |pts: Vec<XY>, closed: bool, spec: &LayerSpec| pline(pts, closed, spec, k, tag);
    let (x0, x1, y0, y1) = (at[0] - head, gx(len), at[1], gy(top));
    let (van, naar) = (net.putten[puts[0]].naam.clone(), net.putten[*puts.last().unwrap()].naam.clone());
    let title = t!("Lengteprofiel {} ({} – {})", "Length profile {} ({} – {})", naam, van, naar);
    let frame_data = record(&[
        ("rioolprofiel", naam.clone()),
        ("rol", "kader".into()),
        ("van", van.clone()),
        ("naar", naar.clone()),
        ("plaats_x", format!("{:.6}", at[0])),
        ("plaats_y", format!("{:.6}", at[1])),
        ("x_nul", format!("{:.6}", gx(0.0))),
        ("y_basis", format!("{:.6}", gy(base))),
        ("basis", format!("{base:.4}")),
        ("overhoging", format!("{v}")),
        ("eenheid", format!("{f}")),
        ("lengte_m", format!("{len:.4}")),
    ]);
    out.put(&frame, [pline(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], true, &frame, k, Some(&frame_data))]);
    let mut row_y = Vec::new();
    let mut y = y0 + band;
    for (title_r, h) in rows {
        let h = h * k;
        row_y.push((y - h, y));
        out.put(&frame, [pl(vec![[x0, y - h], [x1, y - h]], false, &frame)]);
        let t = ctx.text([x0 + 2.0 * k, y - h / 2.0], title_r, 1.8, 0.0, &frame_t, tag);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
        y -= h;
    }
    out.put(&frame, [pl(vec![[x0, y0 + band], [x1, y0 + band]], false, &frame), pl(vec![[at[0], y0], [at[0], y1]], false, &frame)]);
    let mut z = base;
    while z <= top + 1e-9 {
        let yy = gy(z);
        if z > base + 1e-9 && z < top - 1e-9 {
            out.put(&frame, [pl(vec![[at[0], yy], [x1, yy]], false, &frame)]);
        }
        if z < top - 1e-9 {
            let t = ctx.text([at[0] - 2.0 * k, yy + 1.4 * k], &nap(z, 2), 1.8, 0.0, &frame_t, tag);
            out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        }
        z += hstep;
    }
    let mid = |r: usize| (row_y[r].0 + row_y[r].1) / 2.0;
    let rot = FRAC_PI_2;
    for (j, &p) in puts.iter().enumerate() {
        let put = &net.putten[p];
        let x = gx(st[j]);
        out.put(&frame, [pl(vec![[x, y0], [x, row_y[0].0]], false, &frame)]);
        out.put(&frame_t, [ctx.text([x, mid(0)], &put.naam, 1.8, 0.0, &frame_t, tag)]);
        if let Some(g) = put.maaiveld {
            out.put(&frame_t, [ctx.text([x - 1.0 * k, mid(1)], &put.ground_label(g), 1.8, rot, &frame_t, tag)]);
        }
        let arriving = (j > 0).then(|| &net.leidingen[path[j - 1]]);
        let leaving = (j < path.len()).then(|| &net.leidingen[path[j]]);
        let (bob_in, bob_out) = (arriving.and_then(|l| l.bob_naar), leaving.and_then(|l| l.bob_van));
        let level_in = arriving.filter(|_| bob_in.is_some()).map(|l| l.told_levels()[1].clone());
        let level_out = leaving.filter(|_| bob_out.is_some()).map(|l| l.told_levels()[0].clone());
        match (bob_in, bob_out) {
            (Some(a), Some(b)) if (a - b).abs() > 0.005 || arriving.map(|l| l.estimated()[1]) != leaving.map(|l| l.estimated()[0]) => {
                out.put(&frame_t, [ctx.text([x - 1.6 * k, mid(2)], &level_in.unwrap_or_else(unknown), 1.8, rot, &frame_t, tag)]);
                out.put(&frame_t, [ctx.text([x + 2.4 * k, mid(2)], &level_out.unwrap_or_else(unknown), 1.8, rot, &frame_t, tag)]);
            }
            _ => out.put(&frame_t, [ctx.text([x - 1.0 * k, mid(2)], &level_in.or(level_out).unwrap_or_else(unknown), 1.8, rot, &frame_t, tag)]),
        }
        out.put(&frame_t, [ctx.text([x - 1.0 * k, mid(3)], &dec(st[j], 2), 1.8, rot, &frame_t, tag)]);
        let low = [bob_in, bob_out].into_iter().flatten().reduce(f64::min).or(net.bob_laagst(p));
        if let (Some(low), Some(g)) = (low, put.maaiveld) {
            let spec = ctx.layer_in(drawn_status(ctx, put.bestaand, put.layer_status), "RI", &put_object(put.stelsel), Element::G)?;
            let r = put.straal() * f;
            out.put(&spec, [pl(vec![[x - r, gy(low) - 0.15 * v * f], [x + r, gy(low) - 0.15 * v * f], [x + r, gy(g)], [x - r, gy(g)]], true, &spec)]);
        }
    }
    for (j, &i) in path.iter().enumerate() {
        let l = &net.leidingen[i];
        let pl_len = net.lengte(i);
        let (ra, rb) = (net.putten[l.van].straal(), net.putten[l.naar].straal());
        let (sa, sb) = (ra.min(pl_len / 2.0), (pl_len - rb).max(pl_len / 2.0));
        let spec = ctx.layer_in(drawn_status(ctx, l.bestaand, l.layer_status), "RI", &l.nlcs_object(), Element::G)?;
        let d = l.d();
        if let (Some(za), Some(zb)) = (l.bob_at(sa, pl_len), l.bob_at(sb, pl_len)) {
            out.put(&spec, [pl(vec![[gx(st[j] + sa), gy(za)], [gx(st[j] + sb), gy(zb)]], false, &spec), pl(vec![[gx(st[j] + sa), gy(za + d)], [gx(st[j] + sb), gy(zb + d)]], false, &spec)]);
        }
        let xm = gx(st[j] + pl_len / 2.0);
        out.put(&frame_t, [ctx.text([xm, mid(4)], &format!("L={}  i={}", dec(pl_len, 2), net.verhang_told(i)), 1.8, 0.0, &frame_t, tag)]);
        out.put(&frame_t, [ctx.text([xm, mid(5)], &l.label(), 1.8, 0.0, &frame_t, tag)]);
    }
    let mut run: Vec<XY> = Vec::new();
    for (s, z) in &samples {
        match z {
            Some(z) => run.push([gx(*s), gy(*z)]),
            None => {
                if run.len() > 1 {
                    out.put(&ground_l, [pl(std::mem::take(&mut run), false, &ground_l)]);
                }
                run.clear();
            }
        }
    }
    if run.len() > 1 {
        out.put(&ground_l, [pl(run, false, &ground_l)]);
    }
    let t = ctx.text([x0, y1 + 9.0 * k], &title, 3.5, 0.0, &frame_t, tag);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let sub = t!(
        "{} · maaiveld {} · horizontaal 1:{} · verticaal 1:{} (overhoging {}×) · lengte {} m",
        "{} · ground level {} · horizontal 1:{} · vertical 1:{} (exaggeration {}×) · length {} m",
        net.stelsel().label(),
        ground.label(),
        opt.nlcs.scale,
        (opt.nlcs.scale / v).round(),
        super::exaggeration_said(v).with_decimal_mark(),
        dec(len, 1)
    );
    let t = ctx.text([x0, y1 + 4.0 * k], &sub, 1.8, 0.0, &frame_t, tag);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    Ok((at, len, base))
}

fn put_index(net: &Net, name: Option<&str>) -> Result<Option<usize>, String> {
    match name {
        None => Ok(None),
        Some(n) => net.putten.iter().position(|p| p.naam.eq_ignore_ascii_case(n)).map(Some).ok_or_else(|| t!("geen put {} in {}", "no manhole {} in {}", n, net.naam)),
    }
}

struct ProfileFrame {
    status: Option<nlcs::Status>,
    at: XY,
    moved: Result<XY, XY>,
    van: String,
    naar: String,
    exaggeration: Option<f64>,
}

impl ProfileFrame {
    fn stands_at(&self, naam: &str) -> Result<XY, String> {
        match self.moved {
            Ok([x, y]) => Ok([self.at[0] + x, self.at[1] + y]),
            Err(place) => {
                let [x, y] = bridge::from_drawing(place);
                let route: String = [("VAN", &self.van), ("NAAR", &self.naar)].iter().filter(|(_, put)| !put.is_empty()).map(|(key, put)| format!(" {key}={}", api::quoted(put))).collect();
                Err(t!(
                    "het kader van het lengteprofiel van {} is verplaatst, maar de lijnen erin niet. Teken het opnieuw: CIV_SEWER_PROFILE RIOOL={}{route} PLAATS={x:.3},{y:.3} (de plaats van het kader)",
                    "the frame of the length profile of {} was moved, but the lines in it were not. Draw it again: CIV_SEWER_PROFILE RIOOL={}{route} PLAATS={x:.3},{y:.3} (the place of the frame)",
                    naam, api::quoted(naam)
                ))
            }
        }
    }

    fn path(&self, net: &Net, endpoint: impl Fn(&str) -> Option<usize>, warnings: &mut Vec<String>) -> Result<Vec<usize>, String> {
        let (from, to) = (endpoint(&self.van), endpoint(&self.naar));
        let path = net.pad(from, to).or_else(|_| net.pad(None, None))?;
        let start = net.leidingen[path[0]].van;
        let end = net.leidingen[*path.last().unwrap()].naar;
        if (!self.van.is_empty() && from != Some(start)) || (!self.naar.is_empty() && to != Some(end)) {
            warnings.push(t!(
                "geen verbinding meer voor lengteprofiel {} – {}. Het profiel toont nu {} – {}",
                "no connected path for length profile {} – {}. The profile now shows {} – {}",
                self.van, self.naar, net.putten[start].naam, net.putten[end].naam
            ));
        }
        Ok(path)
    }
}

#[derive(Default)]
struct SewerViews {
    checks: Vec<Handle>,
    profiles: Vec<Handle>,
    frames: Vec<ProfileFrame>,
}

fn sewer_views(doc: &CadDocument) -> HashMap<String, SewerViews> {
    let mut views = HashMap::<String, SewerViews>::new();
    for e in doc.model_space_entities() {
        if let Some(name) = data_value(e, "riooltoets") {
            views.entry(name).or_default().checks.push(e.common().handle);
        } else if let Some(name) = data_value(e, "rioolprofiel") {
            let view = views.entry(name).or_default();
            view.profiles.push(e.common().handle);
            if data_value(e, "rol").as_deref() == Some("kader") {
                if let (Some(x), Some(y)) = (num(e, "plaats_x"), num(e, "plaats_y")) {
                    view.frames.push(ProfileFrame {
                        status: status_of_layer(e),
                        at: [x, y],
                        moved: super::as_profiel::moved_since_drawn(e, doc.model_space_entities().filter(|part| data_value(part, "rioolprofiel") == data_value(e, "rioolprofiel"))),
                        van: data_value(e, "van").unwrap_or_default(),
                        naar: data_value(e, "naar").unwrap_or_default(),
                        exaggeration: num(e, "overhoging").filter(|v| *v >= 1.0),
                    });
                }
            }
        }
    }
    views
}

fn old_profile(doc: &CadDocument, naam: &str) -> (Vec<Handle>, Option<ProfileFrame>) {
    let mut view = sewer_views(doc).remove(naam).unwrap_or_default();
    let where_drawn = view.frames.iter().rposition(|frame| frame.moved == Ok([0.0, 0.0]));
    let frame = where_drawn.map(|i| view.frames.remove(i)).or_else(|| view.frames.pop());
    (view.profiles, frame)
}

pub fn profiel(opt: &super::CivielOptions, naam: Option<String>, van: Option<String>, naar: Option<String>, at: Option<XY>, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let (_turn, names) = Turn::wait_for_the_sewers_meant(&ctx, naam, tr("Lengteprofiel riool", "Sewer length profile"))?;
    let doc = super::document(&["riool", "rioolprofiel", "tin"], &[])?;
    let mut chosen = choose(lees(&doc, &ctx), &names, false)?;
    let g = chosen.remove(0);
    if !g.changes().is_empty() {
        return Err(t!("{} is in de tekening gewijzigd ({}): voer eerst CIV_SEWER_UPDATE RIOOL={} uit", "{} was changed in the drawing ({}): run CIV_SEWER_UPDATE RIOOL={} first", g.net.naam, g.changes().join(", "), api::quoted(&g.net.naam)));
    }
    let from = put_index(&g.net, van.as_deref())?;
    let to = put_index(&g.net, naar.as_deref())?;
    let path = g.net.pad(from, to)?;
    progress(t!("Lengteprofiel {} …", "Length profile {} …", g.net.naam));
    let (old, place) = old_profile(&doc, &g.net.naam);
    let at = match at {
        Some(at) => Some(at),
        None => place.map(|p| p.stands_at(&g.net.naam)).transpose()?,
    };
    let mut ground = Grond::new(&ctx, &Terrains::of(&doc), &g)?;
    let mut out = Out::default();
    let (at, len, _) = draw_profile(&ctx, &g.net, &path, &mut ground, None, at, None, &mut out)?;
    let originals = original_layers(&doc, old)?;
    let hs = out.write_to(&t!("Lengteprofiel {}", "Length profile {}", g.net.naam), super::LayerWrite::Append(None, &originals))?;
    bridge::index_add("rioolprofiel", &g.net.naam, &hs, true);
    ground.note_source();
    let names: Vec<String> = std::iter::once(g.net.putten[g.net.leidingen[path[0]].van].naam.clone()).chain(path.iter().map(|i| g.net.putten[g.net.leidingen[*i].naar].naam.clone())).collect();
    api::note("riool", g.net.naam.clone());
    api::note("putten", names.clone());
    api::note("lengte", len);
    api::note("plaats", json!([at[0], at[1]]));
    api::note("kader", hs.first().map(|h| handle_text(*h)).unwrap_or_default());
    let shown: HashSet<_> = path.iter().copied().collect();
    let omitted: Vec<_> = g.net.leidingen.iter().enumerate()
        .filter(|(i, l)| l.layer_status == Some(nlcs::Status::V) && !shown.contains(i))
        .map(|(i, _)| g.net.naam_leiding(i)).collect();
    let on_route: Vec<_> = path.iter().copied().filter(|&i| g.net.leidingen[i].layer_status == Some(nlcs::Status::V)).map(|i| g.net.naam_leiding(i)).collect();
    let on_route_notice = (!on_route.is_empty()).then(|| t!(
        " Dit profiel toont te verwijderen leidingen ({}). Kies een ander traject met VAN= en NAAR=.",
        " This profile includes pipes marked for removal ({}). Use VAN= and NAAR= to choose another route.",
        first_few(&on_route)
    )).unwrap_or_default();
    api::note("getoond_te_verwijderen", on_route);
    let left_out = (!omitted.is_empty()).then(|| t!(
        " Niet in dit profiel, te verwijderen: {}.",
        " Marked for removal and omitted from this profile: {}.",
        first_few(&omitted)
    )).unwrap_or_default();
    api::note("weggelaten_te_verwijderen", omitted);
    let other_ground = ground.other_ground(&g).map(|why| t!(" Let op: {}.", " Note: {}.", why)).unwrap_or_default();
    Ok(t!(
        "Lengteprofiel {} ({} – {}, {} putten, {} m, maaiveld {}): {} elementen.",
        "Length profile {} ({} – {}, {} manholes, {} m, ground level {}): {} entities.",
        g.net.naam,
        names.first().unwrap(),
        names.last().unwrap(),
        names.len(),
        dec(len, 1),
        ground.label(),
        hs.len()
    ) + &on_route_notice + &left_out + &other_ground)
}

#[derive(Clone, Debug, Default)]
pub struct Toets {
    pub q: Option<f64>,
    pub oppervlak: Option<f64>,
    pub regen: Option<f64>,
    pub inwoners: Option<f64>,
    pub putafstand: Option<f64>,
    pub vrij: Option<f64>,
    pub ruwheid: Option<f64>,
}

pub const TOETS_ARGS: &[&str] = &["RIOOL", "Q", "OPPERVLAK", "REGEN", "INWONERS", "PUTAFSTAND", "VRIJ", "RUWHEID"];

impl Toets {
    pub fn from_args(a: &api::Args) -> Result<Toets, String> {
        Ok(Toets {
            q: a.f64("Q")?,
            oppervlak: a.str("OPPERVLAK").map(parse_oppervlak).transpose()?,
            regen: a.f64("REGEN")?,
            inwoners: a.f64("INWONERS")?,
            putafstand: a.f64("PUTAFSTAND")?,
            vrij: a.f64("VRIJ")?,
            ruwheid: a.f64("RUWHEID")?,
        })
    }

    pub fn debiet(&self) -> Option<(f64, String)> {
        if let Some(q) = self.q {
            return Some((q, format!("Q = {} l/s", dec(q, 1))));
        }
        let mut parts = Vec::new();
        let mut q = 0.0;
        if let Some(a) = self.oppervlak {
            let i = self.regen.unwrap_or(REGEN);
            q += a / 10_000.0 * i;
            parts.push(format!("{} ha × {} l/s/ha", dec(a / 10_000.0, 3), dec(i, 0)));
        }
        if let Some(n) = self.inwoners {
            q += n * DWA_PER_INWONER / 3600.0;
            parts.push(t!("{:.0} inwoners × {} l/h", "{:.0} inhabitants × {} l/h", n, dec(DWA_PER_INWONER, 0)));
        }
        (!parts.is_empty()).then(|| (q, format!("{} = {} l/s", parts.join(" + "), dec(q, 1))))
    }
}

#[derive(Clone, Debug)]
pub struct Bevinding {
    pub soort: &'static str,
    pub ernst: &'static str,
    pub object: String,
    pub xy: Metric,
    pub tekst: String,
    pub kort: String,
}

struct Kabel {
    label: String,
    pts: Vec<(Metric, Option<f64>)>,
    references: HeightReferences,
    diepte: Option<f64>,
    stated_width: Option<String>,
}

impl Kabel {
    fn top_at(&self, along: f64) -> Option<f64> {
        let mut run = 0.0;
        for w in self.pts.windows(2) {
            let length = w[0].0.distance(w[1].0);
            if along <= run + length {
                let (from, to) = w[0].1.zip(w[1].1)?;
                return Some(from + (to - from) * (along - run) / length.max(1e-9));
            }
            run += length;
        }
        self.pts.last()?.1
    }

    fn width(&self) -> Option<f64> {
        self.stated_width.as_deref().and_then(crate::gis::klic::width_as_written_by_hand)
    }

    fn why_no_width(&self) -> String {
        match &self.stated_width {
            Some(stated) => t!("de diameter \"{}\" is niet te gebruiken", "the diameter \"{}\" cannot be used", stated),
            None => tr("er staat geen diameter bij", "no diameter is given").into(),
        }
    }
}

struct Clearance {
    metres: f64,
    without_the_width: bool,
}

impl Clearance {
    fn between(cable_top: f64, cable_width: Option<f64>, (pipe_top, pipe_bottom): (f64, f64)) -> Clearance {
        let cable_below = pipe_bottom - cable_top;
        let cable_above = cable_top - cable_width.unwrap_or(0.0) - pipe_top;
        Clearance { metres: cable_above.max(cable_below), without_the_width: cable_width.is_none() && cable_above > cable_below }
    }
}

fn klic_cables(doc: &CadDocument, ctx: &Ctx) -> Vec<Kabel> {
    let f = ctx.f;
    let mut out = Vec::new();
    for e in doc.model_space_entities() {
        if data_value(e, "riool").is_some() || data_value(e, "rioolprofiel").is_some() || data_value(e, "riooltoets").is_some() {
            continue;
        }
        let layer = &e.common().layer;
        let klic = data_value(e, "bron").as_deref() == Some("KLIC") || layer.contains("-KL-");
        if !klic || data_value(e, "thema").as_deref() == Some("graafpolygoon") || layer.contains("-ZZ-") {
            continue;
        }
        let v = vertices(e);
        if v.len() < 2 {
            continue;
        }
        let three_d = matches!(e, EntityType::Polyline3D(_) | EntityType::Line(_) | EntityType::Polyline2D(_)) && v.iter().any(|(_, z)| z.is_some_and(|z| z.abs() > 1e-9));
        let abs = ["diepte_nap", "hoogte_nap", "z_nap", "bovenkant_nap"].iter().find_map(|k| num(e, k));
        let pts = v.iter().map(|(p, z)| (ctx.metric_at(*p), if three_d { z.map(|z| z / f) } else { abs })).collect();
        let mut references = HeightReferences::default();
        if three_d {
            references.include(e);
        } else if abs.is_some() {
            references.add(HeightReference::nap());
        }
        let diepte = ["diepte", "diepte_m", "diepteTovMaaiveld", "diepte_tov_maaiveld", "dekking"].iter().find_map(|k| num(e, k));
        let stated_width = data_value(e, "diameter").filter(|stated| !stated.trim().is_empty());
        let label = match data_value(e, "thema") {
            Some(_) => {
                let mut l = format!("KLIC {}", data_value(e, "thema").unwrap_or_default());
                if let Some(n) = data_value(e, "netbeheerder") {
                    l.push_str(&format!(" ({n})"));
                }
                l
            }
            None => t!("KLIC-laag {}", "KLIC layer {}", layer),
        };
        out.push(Kabel { label, pts, references, diepte, stated_width });
    }
    out
}

struct AnderRiool<'a> {
    label: String,
    stelsel: Option<Stelsel>,
    raw: bool,
    references: &'a HeightReferences,
    route: Route,
    bobs: [Option<f64>; 2],
    clipped: bool,
    d: f64,
    t: f64,
}

impl AnderRiool<'_> {
    fn bob_at(&self, along: f64) -> Option<f64> {
        let [begin, end] = self.bobs;
        begin.zip(end).filter(|_| !self.clipped).map(|(a, b)| a + (b - a) * along / self.route.length())
    }
}

fn other_sewers<'a>(doc: &CadDocument, ctx: &Ctx, nets: &'a [Gelezen], skip: &str, gwsw: &'a HeightReferences) -> Vec<AnderRiool<'a>> {
    let mut out = Vec::new();
    for g in nets.iter().filter(|g| g.net.naam != skip) {
        for (i, l) in g.net.leidingen.iter().enumerate() {
            out.push(AnderRiool { references: &g.net.references, label: format!("{} {}", g.net.naam, g.net.naam_leiding(i)), stelsel: Some(l.stelsel), raw: false, route: g.net.route(i), bobs: [l.bob_van, l.bob_naar], clipped: false, d: l.d(), t: l.t() });
        }
    }
    let in_a_sewer: HashSet<uuid::Uuid> = nets.iter().flat_map(|g| &g.net.leidingen).flat_map(Leiding::sources).collect();
    for e in doc.model_space_entities() {
        if data_value(e, "riool").is_some() || identity_of(e).is_some_and(|(id, _)| in_a_sewer.contains(&id)) {
            continue;
        }
        let [begin, end] = ["bob_beginpunt_leiding", "bob_eindpunt_leiding"].map(|key| num(e, key));
        if begin.or(end).is_none() && !(gwsw_entity(e) && (data_value(e, "beginpunt").is_some() || e.common().layer.contains("LEIDING"))) {
            continue;
        }
        let route = route_of(ctx, e);
        if route.points().len() < 2 {
            continue;
        }
        let dn = num(e, "breedte_leiding").unwrap_or(300.0);
        let mat = data_value(e, "materiaal_leiding").and_then(|m| Materiaal::parse(&m)).unwrap_or(Materiaal::Beton);
        let stelsel = Some(Stelsel::from_gwsw(&data_value(e, "type").unwrap_or_default(), &data_value(e, "stelseltype").unwrap_or_default())).filter(|s| s.is_given());
        out.push(AnderRiool { references: gwsw, label: format!("GWSW {}", data_value(e, "naam").unwrap_or_default()), stelsel, raw: true, route, bobs: [begin, end], clipped: data_value(e, crate::riolering::CUT).is_some(), d: Vorm::of_entity(e, dn, "vorm_leiding").and_then(|v| v.hoogte).unwrap_or(mat.binnen(dn)) / 1000.0, t: mat.wand(dn) / 1000.0 });
    }
    out
}

fn cannot_flow_on(net: &Net, i: usize, others: &[AnderRiool]) -> Option<Bevinding> {
    let l = &net.leidingen[i];
    let put = &net.putten[l.naar];
    let arrives = l.bob_naar.filter(|_| !l.bestaand && !l.stelsel.flows_under_pressure())?;
    let own: Vec<usize> = net.outgoing(l.naar).filter(|j| net.leidingen[*j].stelsel.receives(l.stelsel)).collect();
    let mut leaving: Vec<(String, Option<f64>)> = own.iter().map(|j| (net.naam_leiding(*j), net.leidingen[*j].bob_van)).collect();
    let mut arriving: Vec<(String, Option<f64>)> = Vec::new();
    if own.is_empty() {
        for o in others.iter().filter(|o| o.stelsel.is_some_and(|s| s.receives(l.stelsel))) {
            let (from_a, from_b) = (o.route.start().distance(put.xy), o.route.end().distance(put.xy));
            if from_a.min(from_b) > put.straal().max(0.5) {
                continue;
            }
            let mut comparable = net.references.clone();
            comparable.extend(o.references);
            let ends_here = from_b < from_a;
            let bobs = if comparable.for_calculation().is_ok() { o.bobs } else { [None; 2] };
            let [here, there] = if ends_here { [bobs[1], bobs[0]] } else { bobs };
            let flows_in = here.zip(there).map_or(ends_here, |(here, there)| here < there);
            if flows_in { &mut arriving } else { &mut leaving }.push((o.label.clone(), here));
        }
    }
    let onward = !leaving.is_empty();
    let there = if onward { leaving } else { arriving };
    let known = there.iter().filter_map(|(label, bob)| Some((label, (*bob)?))).min_by(|p, q| p.1.total_cmp(&q.1));
    let name = net.naam_leiding(i);
    let finding = |ernst, tekst, kort| Some(Bevinding { soort: "aansluiting", ernst, object: name.clone(), xy: put.xy, tekst, kort });
    match known {
        Some((label, bob)) if arrives < bob - 1e-3 => finding(
            if onward { "fout" } else { "waarschuwing" },
            t!(
                "leiding {} komt in put {} aan op {}, {} m onder de BOB van {} ({}): {}",
                "pipe {} arrives in manhole {} at {}, {} m below the invert of {} ({}): {}",
                name, put.naam, nap(arrives, 2), dec(bob - arrives, 2), label, nap(bob, 2),
                if onward { tr("het water kan daar niet verder", "the water cannot flow on there") } else { tr("er is geen leiding getekend die het water daar verder afvoert", "no pipe is drawn that takes the water on from there") }
            ),
            t!("{} m onder {}", "{} m below {}", dec(bob - arrives, 2), label),
        ),
        None if !there.is_empty() => finding("waarschuwing", joins_unknown(&name, &put.naam), tr("BOB onbekend", "invert unknown").into()),
        _ => None,
    }
}

fn ends_too_low(net: &Net, others: &[AnderRiool]) -> Vec<String> {
    let ends = (0..net.leidingen.len()).filter(|i| net.outgoing(net.leidingen[*i].naar).next().is_none());
    ends.filter_map(|i| cannot_flow_on(net, i, others)).map(|b| b.tekst).collect()
}

struct RemovedPipe {
    name: String,
    at: Metric,
    replaced: bool,
    blocked_at: Option<String>,
}

fn leave_out_removals(doc: &CadDocument, ctx: &Ctx, g: &mut Gelezen) -> Vec<RemovedPipe> {
    let net = &g.net;
    let removed = Leiding::marked_for_removal;
    if !net.leidingen.iter().any(removed) {
        return Vec::new();
    }
    let connected: HashSet<_> = net.leidingen.iter().filter(|l| !removed(l)).flat_map(|l| [l.van, l.naar]).collect();
    let systems: HashSet<_> = net.leidingen.iter().filter(|l| removed(l)).map(|l| l.stelsel).collect();
    let mut replaced = vec![false; net.leidingen.len()];
    for system in systems {
        let routes = |water| net.replaced_pipes(|l| {
            if removed(l) {
                l.stelsel == system
            } else {
                l.stelsel.receives(water)
            }
        });
        let covered = if system == Stelsel::Gwa {
            routes(Stelsel::Dwa).into_iter().zip(routes(Stelsel::Hwa)).map(|(d, h)| d && h).collect()
        } else {
            routes(system)
        };
        for (done, found) in replaced.iter_mut().zip(covered) {
            *done |= found;
        }
    }
    let flow = net.flow();
    let mut continues = vec![false; net.leidingen.len()];
    for (l, from) in net.leidingen.iter().zip(&flow.from) {
        if !removed(l) {
            for &j in from {
                continues[j] = true;
            }
        }
    }
    let mut disconnected = HashSet::new();
    let mut pipes = Vec::new();
    for (i, l) in net.leidingen.iter().enumerate().filter(|(_, l)| removed(l)) {
        for p in [l.van, l.naar] {
            if !connected.contains(&p) {
                disconnected.extend(g.put_handles[p]);
            }
        }
        let route = net.route(i);
        let blocked = flow.from[i].iter().any(|&j| !removed(&net.leidingen[j]) && !continues[j]);
        pipes.push(RemovedPipe {
            name: net.naam_leiding(i),
            at: route.at(route.length() / 2.0),
            replaced: replaced[i],
            blocked_at: blocked.then(|| net.putten[l.van].naam.clone()),
        });
    }
    let kept: Vec<_> = g.handles.iter()
        .filter(|h| !disconnected.contains(*h))
        .filter_map(|&h| doc.get_entity(h))
        .filter(|e| status_of_layer(e) != Some(nlcs::Status::V) || crate::object_data::value(e, "rol") != Some("leiding"))
        .collect();
    let junctions = g.returned.iter().filter(|r| connected.contains(&r.manhole)).map(|r| net.putten[r.manhole].clone());
    *g = lees_net(ctx, net.naam.clone(), &kept, junctions);
    pipes
}

pub fn toets(opt: &super::CivielOptions, naam: Option<String>, t: Toets, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let (_turn, names) = Turn::wait_for_the_sewers_meant(&ctx, naam, tr("Riooltoets", "Sewer check"))?;
    let (f, k) = (ctx.f, ctx.k);
    let doc = super::document(&["riool", "riooltoets", "tin"], &[])?;
    let mut all = lees(&doc, &ctx);
    let names: Vec<String> = choose(all.clone(), &names, true)?.into_iter().map(|g| g.net.naam).collect();
    let cables = klic_cables(&doc, &ctx);
    let gwsw = HeightReference::nap().into();
    let flow = t.debiet();
    let mut findings: Vec<(String, Bevinding)> = Vec::new();
    let mut hydraulics = Vec::new();
    let mut crossings = Vec::new();
    let mut checked = Vec::new();
    let mut remarks: Vec<String> = Vec::new();
    let mut omitted = Vec::new();
    let mut excluded_pipes = false;
    for g in &mut all {
        let changes = g.changes();
        let removed = leave_out_removals(&doc, &ctx, g);
        excluded_pipes |= !removed.is_empty();
        let name = &g.net.naam;
        if !names.contains(name) {
            continue;
        }
        if !changes.is_empty() {
            let xy = g.net.putten.first().map(|p| p.xy).or_else(|| removed.first().map(|p| p.at)).unwrap_or_default();
            findings.push((name.clone(), Bevinding {
                soort: "gewijzigd", ernst: "fout", object: name.clone(), xy,
                tekst: t!("gewijzigd in de tekening ({}): voer CIV_SEWER_UPDATE RIOOL={} uit", "changed in the drawing ({}): run CIV_SEWER_UPDATE RIOOL={}", changes.join(", "), api::quoted(name)),
                kort: tr("gewijzigd: bijwerken", "changed: update").into(),
            }));
        }
        let mut manholes: Vec<_> = g.net.leidingen.iter()
            .flat_map(|l| [l.van, l.naar])
            .map(|i| &g.net.putten[i])
            .filter(|p| p.marked_for_removal())
            .collect();
        manholes.sort_by(|a, b| a.naam.cmp(&b.naam));
        manholes.dedup_by(|a, b| a.naam == b.naam);
        if removed.is_empty() && manholes.is_empty() {
            continue;
        }
        let pipes: Vec<_> = removed.iter().map(|p| p.name.clone()).collect();
        let nodes: Vec<_> = manholes.iter().map(|p| p.naam.clone()).collect();
        omitted.push(json!({"riool": name, "aantal": pipes.len(), "leidingen": pipes, "putten": nodes}));
        if !pipes.is_empty() {
            remarks.push(t!(
                "{}: {} te verwijderen leiding(en) niet meegerekend ({}).",
                "{}: excluded {} pipe(s) marked for removal ({}).",
                name, pipes.len(), first_few(&pipes)
            ));
        }
        if let Some(first) = manholes.first() {
            remarks.push(t!(
                "{}: op te verwijderen putten ({}) sluiten leidingen aan die blijven. De toets rekent met doorstroming. Kies B voor bestaand of N voor nieuw, bijvoorbeeld\nCIV_SEWER_UPDATE RIOOL={} PUTNR={} STATUS={}\n",
                "{}: pipes that stay connect to manholes marked for removal ({}). The check assumes flow through them. Use B for existing or N for new, for example\nCIV_SEWER_UPDATE RIOOL={} PUTNR={} STATUS={}\n",
                name, first_few(&nodes), api::quoted(name), api::quoted(&first.naam), if first.bestaand { "B" } else { "N" }
            ));
        }
        for p in manholes {
            findings.push((name.clone(), Bevinding {
                soort: "verwijdering", ernst: "waarschuwing", object: p.naam.clone(), xy: p.xy,
                tekst: t!(
                    "Put {} vervalt, maar er blijven leidingen op aangesloten. De toets rekent met doorstroming.",
                    "Manhole {} is marked for removal but has pipes that stay. The check assumes flow through it.",
                    p.naam
                ),
                kort: tr("controleer putstatus", "check manhole status").into(),
            }));
        }
        let empty = g.net.leidingen.is_empty();
        let gaps: Vec<_> = removed.iter().filter(|p| !p.replaced || p.blocked_at.is_some()).collect();
        if let Some(first) = gaps.first() {
            let mut blocked: Vec<_> = gaps.iter().filter_map(|p| p.blocked_at.clone()).collect();
            blocked.sort();
            blocked.dedup();
            let text = if empty {
                tr("Er blijven geen leidingen over om te toetsen.", "No pipes remain to check.").to_owned()
            } else if !blocked.is_empty() {
                t!(
                    "In {} valt de afvoer van een blijvende leiding weg bij put(ten) {}. Het debiet verderop kan te laag zijn. Controleer waar het water heen gaat.",
                    "In {} a pipe that stays loses its outlet at manhole(s) {}. Downstream flows may be too low. Check where the water goes.",
                    name, first_few(&blocked)
                )
            } else {
                t!(
                    "In {} is geen route gevonden die al het water naar dit tracé terugvoert. Het debiet verderop kan te laag zijn. Controleer waar het water heen gaat.",
                    "No route was found in {} that returns all the water to this run. Downstream flows may be too low. Check where the water goes.",
                    name
                )
            };
            remarks.push(text.clone());
            let mut warn = |object, xy| findings.push((name.clone(), Bevinding {
                soort: "verwijdering", ernst: "waarschuwing", object, xy, tekst: text.clone(), kort: if empty { tr("geen leidingen over", "no pipes remain") } else { tr("controleer afvoer", "check drainage") }.into(),
            }));
            if empty {
                warn(name.clone(), first.at);
            } else {
                for pipe in gaps {
                    warn(pipe.name.clone(), pipe.at);
                }
            }
        }
    }
    if excluded_pipes {
        remarks.push(tr(
            "Kruisingen met KLIC en andere leidingen zijn niet getoetst voor te verwijderen leidingen. Die kunnen tijdens het werk nog in de grond liggen.",
            "Pipes marked for removal were excluded from checks for crossings with KLIC utilities and other pipes. They may still be in the ground during construction.",
        ).into());
    }
    api::note("te_verwijderen", omitted);
    let terrains = Terrains::of(&doc);
    for g in all.iter().filter(|g| names.contains(&g.net.naam)) {
        progress(t!("{} toetsen …", "Checking {} …", g.net.naam));
        if g.net.leidingen.is_empty() {
            checked.push(g.net.naam.clone());
            continue;
        }
        let mut net = g.net.clone();
        let mut ground = Grond::new(&ctx, &terrains, g)?;
        let next = ground.next_update(g, opt.step.max(0.5));
        let ground_findings = ground.sample(&mut net, opt.step.max(0.5));
        let others = other_sewers(&doc, &ctx, &all, &net.naam, &gwsw);
        let own: Vec<(Stelsel, AnderRiool)> = net
            .leidingen
            .iter()
            .enumerate()
            .map(|(i, l)| (l.stelsel, AnderRiool { references: &g.net.references, label: format!("{} {}", net.naam, net.naam_leiding(i)), stelsel: Some(l.stelsel), raw: false, route: net.route(i), bobs: [l.bob_van, l.bob_naar], clipped: false, d: l.d(), t: l.t() }))
            .collect();
        let mut add = |b: Bevinding| findings.push((net.naam.clone(), b));
        for b in ground_findings {
            add(b);
        }
        let xy = net.putten.first().map(|p| p.xy).unwrap_or_default();
        let unread = ground.unread(&net.naam).filter(|why| !next.iter().any(|n| n.contains(why)));
        for (why, kort) in unread.map(|why| (why, tr("maaiveld niet te lezen", "ground cannot be read"))).into_iter().chain(next.into_iter().map(|why| (why, tr("bijwerken verandert dit", "an update changes this")))) {
            add(Bevinding { soort: "maaiveld", ernst: "waarschuwing", object: net.naam.clone(), xy, tekst: why, kort: kort.into() });
        }
        if let Some((xy, why)) = ground.design_elsewhere(&net) {
            add(Bevinding { soort: "maaiveld", ernst: "waarschuwing", object: net.naam.clone(), xy, tekst: why, kort: tr("ontwerp ligt elders", "design lies elsewhere").into() });
        }
        let share = net.aandeel();
        if flow.is_some() && !share.splits_at.is_empty() {
            let at: Vec<String> = share.splits_at.iter().map(|k| net.putten[*k].naam.clone()).collect();
            remarks.push(t!(
                "{} splitst zich bij {}: elke tak daar is getoetst op alles wat van boven komt.",
                "{} splits at {}: each branch there is checked on all that comes from above.",
                net.naam, first_few(&at)
            ));
        }
        let turned: Vec<String> = (0..net.leidingen.len()).filter(|i| net.leidingen[*i].turned).map(|i| net.naam_leiding(i)).collect();
        if !turned.is_empty() {
            remarks.push(t!(
                "In {} is bij het overnemen omgedraaid, omdat het eind in de bron hoger lag dan het begin: {}. Loopt het water daar toch andersom, dan klopt het debiet niet.",
                "In {} turned round when it was taken over, because the end lay higher than the start in the source: {}. If the water does run the other way there, the flow is wrong.",
                net.naam, first_few(&turned)
            ));
        }
        for (i, share_i) in share.of_pipe.iter().copied().enumerate() {
            let l = net.leidingen[i].clone();
            let name = net.naam_leiding(i);
            let route = net.route(i);
            let len = route.length();
            let middle = route.at(len / 2.0);
            let along = |x: f64| route.at(x);
            let cover = net.dekking(i);
            if let Some((x, c)) = cover.iter().copied().min_by(|p, q| p.1.total_cmp(&q.1)) {
                if c < l.dekking_min - 0.005 {
                    add(Bevinding { soort: "dekking", ernst: "fout", object: name.clone(), xy: along(x), tekst: t!("leiding {}: dekking {} m op {} m van {}, eis {} m", "pipe {}: cover {} m at {} m from {}, required {} m", name, dec(c, 2), dec(x, 1), net.putten[l.van].naam, dec(l.dekking_min, 2)), kort: t!("dekking {} < {}", "cover {} < {}", dec(c, 2), dec(l.dekking_min, 2)) });
                }
            }
            let s = net.verhang(i);
            if s.is_none() {
                add(Bevinding { soort: "bob", ernst: "waarschuwing", object: name.clone(), xy: middle, tekst: t!("leiding {}: BOB onbekend, dus dekking, verhang, snelheid, capaciteit en vrije ruimte zijn niet getoetst", "pipe {}: invert unknown, so cover, slope, velocity, capacity and clearance have not been checked", name), kort: tr("BOB onbekend", "invert unknown").into() });
            }
            let falls = s.filter(|_| !l.stelsel.flows_under_pressure());
            if let Some(s) = falls.filter(|s| *s <= 0.0) {
                add(Bevinding { soort: "verhang", ernst: "fout", object: name.clone(), xy: middle, tekst: t!("leiding {}: {} (BOB {} → {})", "pipe {}: {} (invert {} → {})", name, if s < 0.0 { tr("tegenverhang", "adverse slope") } else { tr("geen verhang", "no slope") }, known_level(l.bob_van), known_level(l.bob_naar)), kort: tr("tegenverhang", "adverse slope").into() });
            } else if let Some(s) = falls.filter(|s| *s < l.verhang_min - 0.0011 / len.max(1.0)) {
                add(Bevinding { soort: "verhang", ernst: "fout", object: name.clone(), xy: middle, tekst: t!("leiding {}: verhang {} flauwer dan {}", "pipe {}: slope {} flatter than {}", name, verhang_text(s), verhang_text(l.verhang_min)), kort: format!("i {} < {}", verhang_text(s), verhang_text(l.verhang_min)) });
            }
            let max_len = t.putafstand.unwrap_or_else(|| max_putafstand(l.dn));
            if len > max_len + 1e-6 {
                add(Bevinding { soort: "putafstand", ernst: "fout", object: name.clone(), xy: middle, tekst: t!("leiding {}: putafstand {} m, meer dan {} m", "pipe {}: manhole spacing {} m, more than {} m", name, dec(len, 1), dec(max_len, 0)), kort: t!("putafstand {} > {} m", "spacing {} > {} m", dec(len, 0), dec(max_len, 0)) });
            }
            let kr = t.ruwheid.unwrap_or_else(|| l.materiaal.ruwheid()) / 1000.0;
            let (v, qv) = falls.and_then(|s| l.full_flow(s.max(0.0), kr)).unzip();
            if let Some(vorm) = l.vorm.as_ref().filter(|_| falls.is_some() && v.is_none()) {
                add(Bevinding { soort: "capaciteit", ernst: "waarschuwing", object: name.clone(), xy: middle, tekst: t!("leiding {}: {}, voor deze vorm of maat rekent de toets geen snelheid en capaciteit uit, dus die zijn niet getoetst", "pipe {}: {}, for this shape or size the check calculates no velocity and capacity, so they have not been checked", name, l.label()), kort: vorm.told().into() });
            }
            let q = flow.as_ref().filter(|_| l.stelsel.flows_full_under_gravity()).map(|(q, _)| q * share_i);
            if flow.is_some() && q.is_none() {
                let (why, kort) = if l.stelsel.is_given() {
                    (t!("leiding {}: {}, geen vrij verval, dus het ontwerpdebiet is niet getoetst", "pipe {}: {}, not a gravity sewer, so the design flow has not been checked", name, l.stelsel.label()), tr("geen vrij verval", "not a gravity sewer"))
                } else {
                    (
                        t!(
                            "leiding {}: stelsel niet opgegeven, dus het ontwerpdebiet is niet getoetst. Geef het stelsel op met CIV_SEWER_UPDATE LEIDING={} STELSEL=DWA|HWA|GWA|ITR",
                            "pipe {}: system not given, so the design flow has not been checked. Give the system with CIV_SEWER_UPDATE LEIDING={} STELSEL=DWA|HWA|GWA|ITR",
                            name, name
                        ),
                        gwsw::told(gwsw::SYSTEM_NOT_GIVEN),
                    )
                };
                add(Bevinding { soort: "capaciteit", ernst: "waarschuwing", object: name.clone(), xy: middle, tekst: why, kort: kort.into() });
            }
            if let (Some(q), Some(qv)) = (q, qv) {
                if q > qv + 1e-9 {
                    add(Bevinding { soort: "capaciteit", ernst: "fout", object: name.clone(), xy: middle, tekst: t!("leiding {}: ontwerpdebiet {} l/s groter dan de capaciteit bij volle buis {} l/s", "pipe {}: design flow {} l/s exceeds the full-pipe capacity {} l/s", name, dec(q, 1), dec(qv, 1)), kort: format!("Q {} > {} l/s", dec(q, 1), dec(qv, 1)) });
                }
            }
            if let Some(v) = v.filter(|v| s.is_some_and(|s| s > 0.0) && *v < V_MIN) {
                add(Bevinding { soort: "snelheid", ernst: "waarschuwing", object: name.clone(), xy: middle, tekst: t!("leiding {}: snelheid bij volle buis {} m/s, minder dan {} m/s (zelfreiniging)", "pipe {}: full-pipe velocity {} m/s, less than {} m/s (self-cleansing)", name, dec(v, 2), dec(V_MIN, 1)), kort: format!("v {} < {} m/s", dec(v, 2), dec(V_MIN, 1)) });
            }
            if let Some(v) = v.filter(|v| *v > v_max(l.materiaal)) {
                add(Bevinding { soort: "snelheid", ernst: "waarschuwing", object: name.clone(), xy: middle, tekst: t!("leiding {}: snelheid bij volle buis {} m/s, meer dan {} m/s", "pipe {}: full-pipe velocity {} m/s, more than {} m/s", name, dec(v, 2), dec(v_max(l.materiaal), 1)), kort: format!("v {} > {} m/s", dec(v, 2), dec(v_max(l.materiaal), 1)) });
            }
            hydraulics.push(json!({
                "riool": net.naam, "leiding": name, "diameter": l.dn, "vorm": l.vorm.as_ref().map(Vorm::told), "hoogte_mm": l.vorm.as_ref().and_then(|v| v.hoogte), "binnendiameter_mm": l.vorm.is_none().then(|| l.d() * 1000.0), "materiaal": l.materiaal.code(),
                "ruwheid_mm": kr * 1000.0, "verhang": s, "lengte": len, "snelheid_vol": v, "capaciteit_vol": qv, "debiet": q,
                "vullingsgraad": q.zip(qv).map(|(q, qv)| q / qv.max(1e-9)), "dekking_min": cover.iter().map(|c| c.1).reduce(f64::min),
            }));
            let top_and_bottom = |x: f64| l.bob_at(x, len).map(|bob| (bob + l.d() + l.t(), bob - l.t()));
            let incompatible = |soort, label: &str, x: f64, other: &HeightReferences, ground: &Grond| {
                let mut pair = net.references.clone();
                pair.extend(&ground.references);
                pair.extend(other);
                let reason = pair.for_calculation().err()?;
                let xy = along(x);
                let shown = ctx.coordinates(xy);
                let row = json!({
                    "riool": net.naam, "leiding": name, "met": label, "x": shown[0], "y": shown[1],
                    "afstand_van": x, "bob": l.bob_at(x, len), "vrije_ruimte": null, "ok": null,
                    "waarschuwing": reason,
                });
                let warning = Bevinding {
                    soort, ernst: "waarschuwing", object: name.clone(), xy,
                    tekst: t!("leiding {} kruist {}. Vrije ruimte onbekend door {}.", "Pipe {} crosses {}. Clearance unknown due to {}.", name, label, reason),
                    kort: tr("vrije ruimte onbekend", "clearance unknown").into(),
                };
                Some((row, warning))
            };
            let vrij_k = t.vrij.unwrap_or(VRIJ_KLIC);
            for c in &cables {
                let cable = Route::new(c.pts.iter().map(|p| p.0).collect());
                for crossing in route.crossings(&cable) {
                    let x = crossing.along;
                    let at = along(x);
                    let shown = ctx.coordinates(at);
                    let g_here = ground.height(at);
                    let top = match c.top_at(crossing.along_other) {
                        Some(top) => {
                            if let Some((row, warning)) = incompatible("klic", &c.label, x, &c.references, &ground) {
                                crossings.push(row);
                                add(warning);
                                continue;
                            }
                            Some(top)
                        }
                        None => c.diepte.zip(g_here).map(|(d, g)| g - d),
                    };
                    let mut row = json!({"riool": net.naam, "leiding": name, "met": c.label, "x": shown[0], "y": shown[1], "afstand_van": x, "bob": l.bob_at(x, len), "bovenkant_riool": top_and_bottom(x).map(|p| p.0), "maaiveld": g_here});
                    match (top, top_and_bottom(x)) {
                        (Some(top), Some(pipe)) => {
                            let Clearance { metres: clear, without_the_width } = Clearance::between(top, c.width(), pipe);
                            row["bovenkant_kabel"] = json!(top);
                            if without_the_width && clear >= vrij_k {
                                row["vrije_ruimte"] = Value::Null;
                                row["ok"] = Value::Null;
                                add(Bevinding { soort: "klic", ernst: "waarschuwing", object: name.clone(), xy: at, tekst: t!("leiding {} kruist {} op {} m van {}: vrije ruimte niet te bepalen, want {}; zonder de dikte van de kabel/leiding is het {} m, eis {} m", "pipe {} crosses {} at {} m from {}: clearance unknown, because {}; without the thickness of the cable/pipe it is {} m, required {} m", name, c.label, dec(x, 1), net.putten[l.van].naam, c.why_no_width(), dec(clear, 2), dec(vrij_k, 2)), kort: tr("KLIC: dikte onbekend", "KLIC: thickness unknown").into() });
                                crossings.push(row);
                                continue;
                            }
                            row["vrije_ruimte"] = json!((!without_the_width).then_some(clear));
                            row["ok"] = json!(clear >= vrij_k);
                            if clear < vrij_k {
                                let at_most = if without_the_width { tr("hoogstens ", "at most ") } else { "" };
                                add(Bevinding { soort: "klic", ernst: "fout", object: name.clone(), xy: at, tekst: t!("leiding {} kruist {} op {} m van {}: vrije ruimte {}{} m, eis {} m", "pipe {} crosses {} at {} m from {}: clearance {}{} m, required {} m", name, c.label, dec(x, 1), net.putten[l.van].naam, at_most, dec(clear, 2), dec(vrij_k, 2)), kort: t!("KLIC: vrij {} < {}", "KLIC: clear {} < {}", dec(clear, 2), dec(vrij_k, 2)) });
                            }
                        }
                        (Some(top), None) => {
                            row["bovenkant_kabel"] = json!(top);
                            row["ok"] = Value::Null;
                        }
                        (None, _) => {
                            row["ok"] = Value::Null;
                            let depth = g_here.zip(top_and_bottom(x)).map(|(g, (pipe_top, _))| t!(", bovenkant riool {} m onder maaiveld", ", top of the sewer {} m below ground", dec(g - pipe_top, 2))).unwrap_or_default();
                            add(Bevinding { soort: "klic", ernst: "waarschuwing", object: name.clone(), xy: at, tekst: t!("leiding {} kruist {} op {} m van {}; diepte van de kabel/leiding onbekend — BOB {}{}", "pipe {} crosses {} at {} m from {}; depth of the cable/pipe unknown — invert {}{}", name, c.label, dec(x, 1), net.putten[l.van].naam, known_level(l.bob_at(x, len)), depth), kort: tr("KLIC: diepte onbekend", "KLIC: depth unknown").into() });
                        }
                    }
                    crossings.push(row);
                }
            }
            if let Some(finding) = cannot_flow_on(&net, i, &others) {
                add(finding);
            }
            let vrij_r = t.vrij.unwrap_or(VRIJ_RIOOL);
            for o in others.iter().filter(|o| !o.raw || o.bobs.iter().all(Option::is_some)).chain(own.iter().filter(|(s, _)| *s != l.stelsel).map(|(_, o)| o)) {
                let other_len = o.route.length();
                let at_an_end = |along: f64, len: f64| along < 1e-6 * len || along > (1.0 - 1e-6) * len;
                for crossing in route.crossings(&o.route).into_iter().filter(|c| !(at_an_end(c.along, len) && at_an_end(c.along_other, other_len))) {
                    let x = crossing.along;
                    if let Some((row, warning)) = incompatible("kruising", &o.label, x, o.references, &ground) {
                        crossings.push(row);
                        add(warning);
                        continue;
                    }
                    let at = along(x);
                    let shown = ctx.coordinates(at);
                    let other_bob = o.bob_at(crossing.along_other);
                    let (Some(ob), Some((pipe_top, pipe_bottom))) = (other_bob, top_and_bottom(x)) else {
                        crossings.push(json!({"riool": net.naam, "leiding": name, "met": o.label, "x": shown[0], "y": shown[1], "afstand_van": x, "bob": l.bob_at(x, len), "bob_ander": other_bob, "vrije_ruimte": null, "ok": null}));
                        if l.bobs().is_some() {
                            add(Bevinding {
                                soort: "kruising", ernst: "waarschuwing", object: name.clone(), xy: at,
                                tekst: t!("leiding {} kruist {}, waarvan de BOB onbekend is: vrije ruimte niet getoetst", "pipe {} crosses {}, whose invert is unknown: clearance not checked", name, o.label),
                                kort: tr("vrije ruimte onbekend", "clearance unknown").into(),
                            });
                        }
                        continue;
                    };
                    let (o_top, o_bottom) = (ob + o.d + o.t, ob - o.t);
                    let clear = (o_bottom - pipe_top).max(pipe_bottom - o_top);
                    crossings.push(json!({"riool": net.naam, "leiding": name, "met": o.label, "x": shown[0], "y": shown[1], "afstand_van": x, "bob": l.bob_at(x, len), "bob_ander": ob, "vrije_ruimte": clear, "ok": clear >= vrij_r}));
                    if clear < vrij_r {
                        add(Bevinding { soort: "kruising", ernst: "fout", object: name.clone(), xy: at, tekst: t!("leiding {} kruist {}: vrije ruimte {} m, eis {} m (BOB {} en {})", "pipe {} crosses {}: clearance {} m, required {} m (inverts {} and {})", name, o.label, dec(clear, 2), dec(vrij_r, 2), known_level(l.bob_at(x, len)), nap(ob, 2)), kort: t!("riool: vrij {} < {}", "sewer: clear {} < {}", dec(clear, 2), dec(vrij_r, 2)) });
                    }
                }
            }
        }
        ground.validate(net.references.clone()).map_err(|why| format!("{} — {why}", net.naam))?;
        ground.note_source();
        checked.push(net.naam.clone());
    }
    let old: Vec<Handle> = doc.model_space_entities().filter(|e| data_value(e, "riooltoets").is_some_and(|n| checked.contains(&n))).map(|e| e.common().handle).collect();
    if !old.is_empty() {
        bridge::remove_entities(tr("Riooltoets (oud)", "Sewer check (old)"), &old)?;
    }
    let mut out = Out::default();
    let layer = |name: &str, aci: u8| LayerSpec { name: name.into(), color: aci, rgb: nlcs::color_rgb(aci), true_color: None, lineweight: Some(35), linetype: "CONTINUOUS".into(), object_id: 0 };
    let (red, orange) = (layer("OI-RIOOLTOETS", 1), layer("OI-RIOOLTOETS-LET-OP", 30));
    for (net, b) in &findings {
        let spec = if b.ernst == "fout" { &red } else { &orange };
        let data = record(&[("riooltoets", net.clone()), ("soort", b.soort.into()), ("ernst", b.ernst.into()), ("object", b.object.clone()), ("bevinding", b.tekst.clone())]);
        let c = ctx.drawn_at(b.xy);
        out.put(spec, [styled(EntityType::Circle(Circle::from_center_radius(Vector3::new(c[0], c[1], 0.0), 2.5 * k)), spec, 1.0, Some(&data))]);
        let t = ctx.text([c[0] + 3.5 * k, c[1] + 3.0 * k], &b.kort, 1.8, 0.0, spec, Some(&data));
        out.put(spec, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    let _ = f;
    let handles = if out.is_empty() { Vec::new() } else { out.write_handles(tr("Riooltoets", "Sewer check"))? };
    for n in &checked {
        bridge::index_add("riooltoets", n, &handles, true);
    }
    let mut csv = String::from(tr("Riool;Soort;Ernst;Object;X;Y;Bevinding\n", "Sewer;Kind;Severity;Object;X;Y;Finding\n"));
    for (net, b) in &findings {
        let [x, y] = ctx.coordinates(b.xy);
        let row = [net, finding_word(b.soort), finding_word(b.ernst), &b.object, &dec(x, 3), &dec(y, 3), &b.tekst];
        csv.push_str(&(row.map(csv_field).join(";") + "\n"));
    }
    let slug = checked.join("_").replace(' ', "_").to_lowercase();
    let csv_path = bridge::beside_drawing(&format!("riooltoets_{slug}.csv"));
    let csv_path = crate::output::write(&csv_path, csv).unwrap_or(csv_path);
    let errors = findings.iter().filter(|(_, b)| b.ernst == "fout").count();
    let warnings = findings.len() - errors;
    let mut by_kind: Vec<(&'static str, usize)> = Vec::new();
    for (_, b) in &findings {
        match by_kind.iter_mut().find(|(k, _)| *k == b.soort) {
            Some(e) => e.1 += 1,
            None => by_kind.push((b.soort, 1)),
        }
    }
    api::note("riolen", checked.clone());
    api::note("fouten", errors);
    api::note("waarschuwingen", warnings);
    api::note("bevindingen", findings.iter().map(|(n, b)| {
        let [x, y] = ctx.coordinates(b.xy);
        json!({"riool": n, "soort": b.soort, "ernst": b.ernst, "object": b.object, "x": x, "y": y, "tekst": b.tekst})
    }).collect::<Vec<_>>());
    api::note("leidingen", hydraulics);
    api::note("kruisingen", crossings.clone());
    api::note("klic_objecten", cables.len());
    api::note("debiet", flow.as_ref().map(|f| json!({"q": f.0, "uitleg": f.1})).unwrap_or(Value::Null));
    api::note("csv", csv_path.to_string_lossy().into_owned());
    api::note("markeringen", handles.len());
    let kinds = by_kind.iter().map(|(k, n)| format!("{} {n}", finding_word(k))).collect::<Vec<_>>().join(", ");
    Ok(t!(
        "Riooltoets {}: {} fout(en), {} waarschuwing(en){}; {} kruising(en) ({} KLIC-objecten in de tekening){}.{} Rapport: {}",
        "Sewer check {}: {} error(s), {} warning(s){}; {} crossing(s) ({} KLIC objects in the drawing){}.{} Report: {}",
        checked.join(", "),
        errors,
        warnings,
        if kinds.is_empty() { String::new() } else { format!(" ({kinds})") },
        crossings.len(),
        cables.len(),
        flow.map(|f| format!("; {}", f.1)).unwrap_or_else(|| tr("; geen ontwerpdebiet (Q=, OPPERVLAK= of INWONERS=)", "; no design flow (Q=, OPPERVLAK= or INWONERS=)").into()),
        remarks.iter().map(|s| format!(" {s}")).collect::<String>(),
        csv_path.display()
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formaat {
    Gwsw,
    Csv,
    Hydx,
}

impl Formaat {
    pub fn parse(s: &str) -> Option<Formaat> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "gwsw" | "orox" | "ttl" | "gwsw-orox" | "rdf" => Formaat::Gwsw,
            "csv" => Formaat::Csv,
            "hydx" | "gwsw-hydx" | "hyd" => Formaat::Hydx,
            _ => return None,
        })
    }
}

type ToPlane = Box<dyn Fn(Metric) -> Result<XY, String>>;

fn abroad(ctx: &Ctx, nets: &[&Net]) -> Result<Option<crate::gis::site::Site>, String> {
    let Some(site) = &ctx.site else { return Ok(None) };
    let lonlat = crate::gis::crs::Transformer::new(&site.crs, "EPSG:4326")?;
    for put in nets.iter().flat_map(|net| &net.putten) {
        let [lon, lat] = lonlat.apply(site.coordinates(put.xy))?;
        if crate::gis::crs::in_netherlands(lon, lat) {
            return Ok(None);
        }
    }
    Ok(Some(site.clone()))
}

fn to_rd(ctx: &Ctx) -> Result<ToPlane, String> {
    match &ctx.site {
        Some(s) if s.crs != "EPSG:28992" => {
            let t = crate::gis::crs::Transformer::new(&s.crs, "EPSG:28992")?;
            let site = s.clone();
            Ok(Box::new(move |p| t.apply(site.coordinates(p))))
        }
        _ => Ok(Box::new(|p| Ok(p.metres()))),
    }
}

pub struct Subjects {
    pub putten: Vec<Vec<gwsw::Subject>>,
    pub leidingen: Vec<Vec<gwsw::Subject>>,
    pub ns: uuid::Uuid,
}

impl Subjects {
    fn of(chosen: &[&Gelezen], ids: &crate::identity::Identities) -> Subjects {
        let ns = ids.drawing();
        let one = |h: Option<Handle>, net: &str, what: &str| match h {
            Some(h) => {
                let id = ids.get(h);
                gwsw::Subject::of(id.element(), if id.part == 0 { ids.source(h) } else { None })
            }
            None => gwsw::Subject::of(crate::identity::derive(ns, &format!("gwsw:{net}:{what}")), None),
        };
        Subjects {
            putten: chosen.iter().map(|g| g.net.putten.iter().enumerate().map(|(i, p)| one(g.put_handles.get(i).copied().flatten(), &g.net.naam, &p.naam)).collect()).collect(),
            leidingen: chosen.iter().map(|g| (0..g.net.leidingen.len()).map(|i| one(g.leiding_handles.get(i).copied().flatten(), &g.net.naam, &g.net.naam_leiding(i))).collect()).collect(),
            ns,
        }
    }
}

const MANHOLE: &str = "Inspectieput";
const MANHOLE_ID: &str = "put_id";
const MANHOLE_SOURCE: &str = "put_bron";

pub fn orox_of(nets: &[&Net], subjects: &Subjects, rd: &dyn Fn(Metric) -> Result<XY, String>) -> Result<gwsw::Orox, String> {
    let mut o = gwsw::Orox { app: format!("Open Infra {}", env!("CARGO_PKG_VERSION")), datum: chrono::Local::now().format("%Y-%m-%d").to_string(), stelsels: Vec::new(), putten: Vec::new(), leidingen: Vec::new() };
    let mut kinds: HashMap<&str, Stelsel> = HashMap::new();
    let without_system: HashSet<&str> = nets.iter().flat_map(|net| &net.leidingen).filter(|l| !l.stelsel.is_given()).filter_map(|l| l.stelsel_iri.as_deref()).collect();
    let (mut named_by_network, named_by_type): (Vec<&Leiding>, Vec<&Leiding>) = nets.iter().flat_map(|net| &net.leidingen).partition(|l| gwsw::system(l.gwsw_soort(), "").is_none());
    named_by_network.extend(named_by_type);
    let pipes = named_by_network.into_iter().map(|l| (&l.stelsel_iri, l.stelsel));
    let manholes = nets.iter().flat_map(|net| net.putten.iter().map(|p| (&p.stelsel_iri, p.stelsel)));
    for (key, s) in pipes.chain(manholes) {
        if let Some(key) = key {
            kinds.entry(key.as_str()).or_insert(if without_system.contains(key.as_str()) { Stelsel::NietOpgegeven } else { s });
        }
    }
    let network_with = |net: &Net, s: Stelsel, own: &Option<String>| {
        own.clone().or_else(|| net.putten.iter().filter(|p| p.stelsel == s).map(|p| &p.stelsel_iri).chain(net.leidingen.iter().filter(|l| l.stelsel == s).map(|l| &l.stelsel_iri)).find_map(Clone::clone))
    };
    let stelsel_of = |net: &Net, s: Stelsel, key: Option<String>, list: &mut Vec<gwsw::OroxStelsel>| -> usize {
        let kind = key.as_deref().and_then(|k| kinds.get(k)).copied().unwrap_or(s);
        let (iri, label) = match key {
            Some(k) if gwsw::absolute(&k) => (k, format!("{} {}", net.naam, kind.code())),
            Some(k) => {
                let label = k.split_once("] ").map(|(_, l)| l.to_string()).filter(|l| !l.is_empty()).unwrap_or_else(|| format!("{} {}", net.naam, kind.code()));
                (format!("urn:uuid:{}", crate::identity::derive(subjects.ns, &format!("gwsw:stelsel:{k}"))), label)
            }
            None => {
                let label = format!("{} {}", net.naam, kind.code());
                (format!("urn:uuid:{}", crate::identity::derive(subjects.ns, &format!("gwsw:stelsel:{label}"))), label)
            }
        };
        match list.iter().position(|x| x.iri == iri) {
            Some(i) => i,
            None => {
                list.push(gwsw::OroxStelsel { iri, klasse: kind.gwsw_stelsel().into(), label });
                list.len() - 1
            }
        }
    };
    let says_its_system = |key: &str, kind: &str, s: Stelsel| kinds.get(key).is_none_or(|network| Stelsel::from_gwsw(kind, network.gwsw_stelsel()) == s);
    for (n, net) in nets.iter().enumerate() {
        let base = o.putten.len();
        for (i, p) in net.putten.iter().enumerate() {
            let network = network_with(net, p.stelsel, &p.stelsel_iri).filter(|key| says_its_system(key, MANHOLE, p.stelsel));
            let st = stelsel_of(net, p.stelsel, network, &mut o.stelsels);
            let depth = p.delivered_ground().zip(net.bob_laagst(i).filter(|_| !net.bob_laagst_is_estimate(i))).map(|(g, b)| ((g - b) * 1000.0).round()).filter(|h| (500.0..=4000.0).contains(h));
            o.putten.push(gwsw::OroxPut {
                subject: subjects.putten[n][i].clone(),
                naam: p.gwsw_naam().into(),
                klasse: MANHOLE.into(),
                stelsel: st,
                xy: rd(p.xy)?,
                maaiveld: p.delivered_ground(),
                maat: p.maat,
                hoogte: depth,
                materiaal: None,
                ontwerp: !p.bestaand,
            });
        }
        for (i, l) in net.leidingen.iter().enumerate() {
            let network = network_with(net, l.stelsel, &l.stelsel_iri).filter(|key| says_its_system(key, l.gwsw_soort(), l.stelsel));
            let st = stelsel_of(net, l.stelsel, network, &mut o.stelsels);
            o.leidingen.push(gwsw::OroxLeiding {
                subject: subjects.leidingen[n][i].clone(),
                naam: format!("{}-{}", net.putten[l.van].gwsw_naam(), net.putten[l.naar].gwsw_naam()),
                klasse: l.gwsw_soort().into(),
                stelsel: st,
                van: base + l.van,
                naar: base + l.naar,
                punten: net.route(i).points().iter().map(|&p| rd(p)).collect::<Result<_, _>>()?,
                breedte: l.dn,
                hoogte: l.vorm.as_ref().map_or(Some(l.dn), |v| v.hoogte),
                vorm: l.vorm.as_ref().map_or("Rond".into(), |v| v.soort.clone()),
                materiaal: l.materiaal.gwsw().into(),
                lengte: net.lengte(i),
                bob_van: l.bob_van,
                bob_naar: l.bob_naar,
                ontwerp: !l.bestaand,
                geschat: l.estimated(),
            });
        }
    }
    Ok(o)
}

fn finding_word(word: &'static str) -> &'static str {
    let english = match word {
        "fout" => "error",
        "waarschuwing" => "warning",
        "aansluiting" => "connection",
        "capaciteit" => "capacity",
        "dekking" => "cover",
        "gewijzigd" => "changed",
        "klic" => "KLIC",
        "kruising" => "crossing",
        "maaiveld" => "ground",
        "putafstand" => "manhole spacing",
        "snelheid" => "velocity",
        "verhang" => "slope",
        "verwijdering" => "removal",
        other => other,
    };
    tr(word, english)
}

fn csv_field(s: &str) -> String {
    if s.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

pub fn csv_of(nets: &[&Net], plane: &str, place: &dyn Fn(Metric) -> Result<XY, String>) -> Result<(String, String), String> {
    let mut puts = t!(
        "Riool;Putnummer;Stelsel;X ({plane});Y ({plane});Maaiveld (m);Afmeting (mm);BOB laagst (m);Diepte (m);Bestaand;Hoogtereferentie;Afstand bij geschat maaiveld (m);Maaiveld uit terrein;BOB laagst geschat\n",
        "Sewer;Manhole;System;X ({plane});Y ({plane});Ground level (m);Size (mm);Lowest invert (m);Depth (m);Existing;Height reference;Ground estimate distance (m);Ground level from terrain;Lowest invert estimated\n"
    );
    let mut pipes = String::from(tr(
        "Riool;Leiding;Van;Naar;Stelsel;Materiaal;Diameter (mm);Binnendiameter (mm);Wanddikte (mm);Lengte (m);BOB van (m);BOB naar (m);Verhang;Verhang (1:n);Dekking min (m);Eis dekking (m);Eis verhang;Bestaand;Hoogtereferentie;Vorm;Breedte (mm);Hoogte (mm);BOB van geschat;BOB naar geschat\n",
        "Sewer;Pipe;From;To;System;Material;Diameter (mm);Inner diameter (mm);Wall (mm);Length (m);Invert from (m);Invert to (m);Slope;Slope (1:n);Smallest cover (m);Required cover (m);Required slope;Existing;Height reference;Shape;Width (mm);Height (mm);Invert from estimated;Invert to estimated\n",
    ));
    let yes_no = |value: bool| if value { tr("ja", "yes") } else { tr("nee", "no") };
    let opt_dec = |v: Option<f64>, n: usize| v.map(|v| dec(v, n)).unwrap_or_default();
    for net in nets {
        let reference = net.references.common().ok().filter(HeightReference::known).map(|r| csv_field(&r.label())).unwrap_or_default();
        for (i, p) in net.putten.iter().enumerate() {
            let q = place(p.xy)?;
            let low = net.bob_laagst(i);
            puts.push_str(&format!(
                "{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
                csv_field(&net.naam),
                csv_field(&p.naam),
                p.stelsel.told(),
                dec(q[0], 3),
                dec(q[1], 3),
                opt_dec(p.maaiveld, 3),
                p.maat_text(),
                opt_dec(low, 3),
                opt_dec(p.maaiveld.zip(low).map(|(g, b)| g - b), 3),
                yes_no(p.bestaand),
                reference,
                opt_dec(p.maaiveld_schatting_m, 3),
                yes_no(p.maaiveld.is_some() && !p.maaiveld_vast),
                yes_no(net.bob_laagst_is_estimate(i))
            ));
        }
        for (i, l) in net.leidingen.iter().enumerate() {
            let cover = net.dekking(i).iter().map(|c| c.1).reduce(f64::min).or(l.opgeslagen_dekking);
            pipes.push_str(&format!(
                "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
                csv_field(&net.naam),
                csv_field(&net.naam_leiding(i)),
                csv_field(&net.putten[l.van].naam),
                csv_field(&net.putten[l.naar].naam),
                l.stelsel.told(),
                l.materiaal.label(),
                l.vorm.is_none().then(|| format!("{:.0}", l.dn)).unwrap_or_default(),
                l.vorm.is_none().then(|| dec(l.materiaal.binnen(l.dn), 1)).unwrap_or_default(),
                dec(l.materiaal.wand(l.dn), 1),
                dec(net.lengte(i), 3),
                opt_dec(l.bob_van, 3),
                opt_dec(l.bob_naar, 3),
                opt_dec(net.verhang(i), 5),
                net.verhang(i).map(|_| net.verhang_told(i)).unwrap_or_default(),
                opt_dec(cover, 3),
                dec(l.dekking_min, 2),
                verhang_text(l.verhang_min),
                yes_no(l.bestaand),
                reference,
                l.vorm.as_ref().map_or(tr("rond;;", "round;;").into(), |v| format!("{};{:.0};{}", csv_field(v.told()), l.dn, v.hoogte.map(|h| format!("{h:.0}")).unwrap_or_default())),
                yes_no(l.estimated()[0]),
                yes_no(l.estimated()[1])
            ));
        }
    }
    Ok((puts, pipes))
}

pub fn export(opt: &super::CivielOptions, naam: Option<String>, formaat: Option<Formaat>, pad: Option<std::path::PathBuf>) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let (_turn, names) = Turn::wait_for_the_sewers_meant(&ctx, naam, tr("Riool exporteren", "Export sewer"))?;
    let doc = super::document(&["riool"], &[])?;
    let chosen = choose(lees(&doc, &ctx), &names, true)?;
    if let Some(g) = chosen.iter().find(|g| !g.changes().is_empty()) {
        return Err(t!("{} is in de tekening gewijzigd ({}): voer eerst CIV_SEWER_UPDATE RIOOL={} uit", "{} was changed in the drawing ({}): run CIV_SEWER_UPDATE RIOOL={} first", g.net.naam, g.changes().join(", "), api::quoted(&g.net.naam)));
    }
    let nets: Vec<&Net> = chosen.iter().map(|g| &g.net).collect();
    let abroad = abroad(&ctx, &nets)?;
    let project_abroad = abroad.as_ref().is_some_and(|site| !crate::gis::crs::in_netherlands(site.lon, site.lat));
    let formaat = formaat.unwrap_or(if project_abroad { Formaat::Csv } else { Formaat::Gwsw });
    if let Some(site) = abroad.as_ref().filter(|_| formaat != Formaat::Csv) {
        if let Some(put) = nets.iter().flat_map(|net| &net.putten).next().filter(|_| !project_abroad) {
            let [x, y] = site.coordinates(put.xy);
            let crs = &site.crs;
            let millimetre = |v: f64| (v * 1000.0).round() / 1000.0;
            let [e, n] = crate::gis::site::Site { absolute: true, ..site.clone() }.to_drawing([site.origin_e, site.origin_n], ctx.f).map(millimetre);
            let (zero, place) = ("0,0".to_string(), format!("{e},{n}"));
            let (drawn, from, to) = if site.absolute {
                (tr("vanaf 0,0", "from 0,0"), zero, place)
            } else {
                (tr("op zijn eigen coördinaten", "at its own coordinates"), place, zero)
            };
            return Err(t!(
                "De projectlocatie ({}) ligt in Nederland, maar put {} ligt op X {x:.2}, Y {y:.2} in {crs}, en dat is erbuiten. GWSW en HydX zijn Nederlandse formaten in RD. Ligt het riool daar echt, gebruik dan CIV_SEWER_EXPORT FORMAAT=CSV: dat geeft de coördinaten in {crs}. Is het riool {drawn} getekend, verplaats het dan, en het maaiveld als dat daar ook ligt, met MOVE van {from} naar {to} en voer CIV_SEWER_UPDATE uit.",
                "The project location ({}) is in the Netherlands, but manhole {} is at X {x:.2}, Y {y:.2} in {crs}, which is outside it. GWSW and HydX are Dutch formats in RD. If the sewer really lies there, use CIV_SEWER_EXPORT FORMAAT=CSV: that gives the coordinates in {crs}. If the sewer was drawn {drawn}, move it, and the ground if that lies there too, with MOVE from {from} to {to} and run CIV_SEWER_UPDATE.",
                site.label,
                put.naam
            ));
        }
        return Err(t!(
            "GWSW en HydX zijn Nederlandse uitwisselformaten in RD en NAP; dit riool ligt buiten Nederland. Gebruik CIV_SEWER_EXPORT FORMAAT=CSV: dat geeft de coördinaten in {}.",
            "GWSW and HydX are Dutch exchange formats in RD and NAP; this sewer lies outside the Netherlands. Use CIV_SEWER_EXPORT FORMAAT=CSV: that gives the coordinates in {}.",
            site.crs
        ));
    }
    let mut warnings = Vec::new();
    for net in &nets {
        if formaat == Formaat::Csv {
            if let Err(why) = net.references.common() {
                warnings.push(format!("{} — {why}", net.naam));
            }
        } else {
            let basis = net.references.for_calculation()?;
            if !basis.permits_fill(&HeightReference::nap()) {
                return Err(t!(
                    "{} gebruikt {}. GWSW en HydX verwachten NAP. Kies CSV om het eigen peil te behouden.",
                    "{} uses {}. GWSW and HydX expect NAP. Choose CSV to keep the original reference.",
                    net.naam, basis.label()
                ));
            }
            if !basis.known() {
                warnings.push(t!("{} mist een hoogtereferentie. Controleer of de hoogtes in NAP zijn.", "{} has no height reference. Check that the heights use NAP.", net.naam));
            }
            let estimates = net.putten.iter().filter(|p| p.maaiveld_schatting_m.is_some()).count();
            if estimates > 0 {
                warnings.push(t!("{} — geschat maaiveld weggelaten bij {} put(ten)", "{} — estimated ground omitted for {} manhole(s)", net.naam, estimates));
            }
            let not_measured: Vec<String> = net.putten.iter().filter(|p| p.ground_was_not_measured() && p.direct_ground().is_some()).map(|p| p.naam.clone()).collect();
            if !not_measured.is_empty() {
                warnings.push(t!(
                    "{} — maaiveld weggelaten bij bestaande put {}: het komt uit het terrein en is daar niet gemeten; geef het gemeten maaiveld met PUTNR= en MAAIVELD=",
                    "{} — ground level omitted for existing manhole {}: it comes from the terrain and was not measured there; give the measured one with PUTNR= and MAAIVELD=",
                    net.naam,
                    first_few(&not_measured)
                ));
            }
        }
    }
    let pumped: Vec<String> = nets.iter().flat_map(|net| (0..net.leidingen.len()).filter(|i| net.leidingen[*i].stelsel.flows_under_pressure()).map(|i| net.naam_leiding(i))).collect();
    if formaat == Formaat::Hydx && !pumped.is_empty() {
        warnings.push(t!(
            "HydX heeft geen type voor een pers- of vacuümleiding: {} {} erin als gewone gesloten leiding (GSL), met het stelsel in ALG_TOE. Laat een rekenprogramma ze niet als vrijvervalleiding doorrekenen",
            "HydX has no type for a pressure or vacuum main: {} {} in it as an ordinary closed pipe (GSL), with the system in ALG_TOE. Do not let a calculation program treat them as gravity pipes",
            first_few(&pumped),
            if pumped.len() == 1 { tr("staat", "is") } else { tr("staan", "are") }
        ));
    }
    let plane = abroad.as_ref().map_or("RD".to_string(), |site| site.crs.clone());
    let place: ToPlane = match abroad {
        Some(site) => Box::new(move |p| Ok(site.coordinates(p))),
        None => to_rd(&ctx)?,
    };
    let slug = if nets.len() == 1 { orox_slug(&nets[0].naam) } else { "riolering".into() };
    let n_put: usize = nets.iter().map(|n| n.putten.len()).sum();
    let n_pipe: usize = nets.iter().map(|n| n.leidingen.len()).sum();
    api::note("riolen", nets.iter().map(|n| n.naam.clone()).collect::<Vec<_>>());
    api::note("putten", n_put);
    api::note("leidingen", n_pipe);
    let mut msg = match formaat {
        Formaat::Gwsw => {
            let path = pad.unwrap_or_else(|| bridge::beside_drawing(&format!("{slug}.orox.ttl")));
            let drawing = crate::identity::DrawingId::read();
            let ids = crate::identity::Identities::read(&doc, drawing.id);
            let refs: Vec<&Gelezen> = chosen.iter().collect();
            let o = orox_of(&nets, &Subjects::of(&refs, &ids), &*place)?;
            let text = gwsw::write_orox(&o);
            let kept = drawing.keep()?;
            let path = crate::output::write(&path, &text).inspect_err(|_| {
                if kept {
                    drawing.forget();
                }
            })?;
            let exported = chosen.iter().flat_map(|g| g.put_handles.iter().chain(&g.leiding_handles)).flatten().copied();
            let stamps: Vec<_> = ids.stamps(exported).into_iter().map(|(h, r)| (h, doc.get_entity(h).map(|e| e.common().layer.clone()).unwrap_or_default(), r)).collect();
            let stored = crate::identity::store(&stamps);
            api::note("identiteiten", stored.objects);
            api::note("bestand", path.to_string_lossy().into_owned());
            api::note("gwsw_versie", gwsw::OROX_VERSIE);
            let mut msg = t!("GWSW-OroX (GWSW {}): {} putten, {} leidingen → {}", "GWSW-OroX (GWSW {}): {} manholes, {} pipes → {}", gwsw::OROX_VERSIE, n_put, n_pipe, path.display());
            if stored.objects > 0 {
                msg.push_str(&t!("; {} objecten kregen een vaste identiteit: sla de tekening op om die te bewaren", "; {} objects got a persistent identity: save the drawing to keep them", stored.objects));
            } else if kept {
                msg.push_str(tr("; de tekening kreeg een vaste identiteit, waar de stelsels hun naam aan ontlenen: sla de tekening op om die te bewaren", "; the drawing got a persistent identity, which names its networks: save the drawing to keep it"));
            }
            if stored.refused > 0 {
                msg.push_str(&t!("; {} objecten kregen geen vaste identiteit ({}): een volgende export kan ze anders noemen", "; {} objects got no persistent identity ({}): a later export can name them differently", stored.refused, stored.why.unwrap_or_default()));
            }
            msg
        }
        Formaat::Hydx => {
            let dir = pad.unwrap_or_else(|| bridge::beside_drawing(&format!("{slug}_hydx")));
            let desc = nets.iter().map(|n| n.naam.clone()).collect::<Vec<_>>().join(", ");
            let t = super::hydx::tables(&nets, &*place, &super::hydx::today(), &desc)?;
            let files = super::hydx::write(&dir, &t)?;
            api::note("bestanden", files.iter().map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>());
            t!("GWSW-HydX: {} putten, {} leidingen, {} bestanden → {}", "GWSW-HydX: {} manholes, {} pipes, {} files → {}", n_put, n_pipe, files.len(), dir.display())
        }
        Formaat::Csv => {
            let base = pad.unwrap_or_else(|| bridge::beside_drawing(&format!("{slug}.csv")));
            let stem = base.with_extension("");
            let (p_put, p_pipe) = (std::path::PathBuf::from(format!("{}_putten.csv", stem.display())), std::path::PathBuf::from(format!("{}_leidingen.csv", stem.display())));
            let (a, b) = csv_of(&nets, &plane, &*place)?;
            let p_put = crate::output::write(&p_put, a)?;
            let p_pipe = crate::output::write(&p_pipe, b)?;
            api::note("bestanden", vec![p_put.to_string_lossy().into_owned(), p_pipe.to_string_lossy().into_owned()]);
            t!("CSV: {} putten → {}, {} leidingen → {}", "CSV: {} manholes → {}, {} pipes → {}", n_put, p_put.display(), n_pipe, p_pipe.display())
        }
    };
    if !warnings.is_empty() {
        msg.push_str(&format!(" — {}", warnings.join(". ")));
        api::note("waarschuwingen", warnings);
    }
    Ok(msg)
}

fn orox_slug(name: &str) -> String {
    gwsw::orox_local(&name.to_lowercase())
}

pub fn import(opt: &super::CivielOptions, path: &std::path::Path) -> Result<String, String> {
    let site = bridge::site().ok_or(tr("stel eerst de projectlocatie in (GIS → Locatie): GWSW ligt in RD", "set the project location first (GIS → Location): GWSW data is in RD"))?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data = gwsw::read_orox(&text)?;
    for (c, f) in &data {
        api::note(c, f.len());
    }
    let msg = crate::riolering::place(&site, &data, |drawn| opt.nlcs.clone().as_in(&crate::discipline::Disciplines::of(drawn.iter().copied()), crate::discipline::GWSW))?;
    Ok(format!("{} ({})", msg, path.file_name().and_then(|n| n.to_str()).unwrap_or("")))
}

fn gwsw_naam<'a>(naam: &'a str, bron: Option<&'a str>) -> &'a str {
    match bron {
        Some(b) if naam.strip_prefix(b).and_then(|r| r.strip_prefix('_')).is_some_and(|k| k.parse::<u32>().is_ok()) => b,
        _ => naam,
    }
}

pub const GWSW_CARRIES: crate::compare::Carried = &[
    ("riool/put", &["put", "stelsel", "maaiveld", "breedte_put", "lengte_put", "vorm", "bestaand"]),
    ("riool/leiding", &["leiding", "van", "naar", "stelsel", "diameter", "vorm", "hoogte_leiding", "materiaal", "bob_van", "bob_naar", "bestaand"]),
];

pub fn as_written_to_gwsw(side: &mut crate::compare::Side) {
    let mut names: HashMap<(String, String), String> = HashMap::new();
    for s in side.states.iter().filter(|s| s.kind == "riool/put") {
        if let (Some(net), Some(naam)) = (s.fields.get("riool"), s.fields.get("put")) {
            names.insert((net.clone(), naam.clone()), gwsw_naam(naam, s.fields.get("bron_naam").map(String::as_str)).to_string());
        }
    }
    for s in side.states.iter_mut() {
        let Some(net) = s.fields.get("riool").cloned() else { continue };
        let written = |k: &str| s.fields.get(k).and_then(|n| names.get(&(net.clone(), n.clone()))).cloned();
        let names: Vec<(&str, String)> = match s.kind.as_str() {
            "riool/put" => written("put").map(|n| ("put", n)).into_iter().collect(),
            "riool/leiding" => match (written("van"), written("naar")) {
                (Some(van), Some(naar)) => vec![("leiding", format!("{van}-{naar}")), ("van", van), ("naar", naar)],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        for (k, v) in names {
            s.set(k, v);
        }
        if matches!(s.kind.as_str(), "riool/put" | "riool/leiding") && !s.fields.contains_key("bestaand") {
            s.set("bestaand", "nee".into());
        }
        if s.kind == "riool/put" {
            if s.fields.contains_key("maaiveld_schatting_m") || s.fields.contains_key(GROUND_REPLACED_RECORD) {
                s.set("maaiveld", String::new());
            }
            if let Some([b, l]) = s.fields.get("afmeting").and_then(|a| read_maat(a)) {
                s.set("breedte_put", format!("{b:.0}"));
                s.set("lengte_put", format!("{:.0}", if l > 0.0 { l } else { b }));
            }
            s.reshape(|shape| {
                let n = shape.points.len().max(1) as f64;
                let centre = shape.points.iter().fold([0.0; 3], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n, c[2] + p[2] / n]);
                *shape = crate::compare::Shape {
                    entity: std::mem::take(&mut shape.entity),
                    layer: std::mem::take(&mut shape.layer),
                    style: std::mem::take(&mut shape.style),
                    outline: std::mem::take(&mut shape.outline),
                    points: vec![centre],
                    ..Default::default()
                };
            });
        }
    }
}

pub fn gwsw_side(path: &std::path::Path, ctx: &Ctx) -> Result<crate::compare::Side, String> {
    use std::collections::BTreeMap;
    let site = ctx.site.as_ref().ok_or(tr("stel eerst de projectlocatie in (GIS → Locatie): GWSW ligt in RD", "set the project location first (GIS → Location): GWSW data is in RD"))?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data = gwsw::read_orox(&text)?;
    let to_site = crate::gis::vector::data_to_site(site, "EPSG:28992", &[])?;
    let at = |p: XY| -> Option<[f64; 3]> {
        let d = ctx.to_drawing(to_site(p)?);
        Some([d[0] / ctx.f, d[1] / ctx.f, f64::NAN])
    };
    let prop = |f: &Feature, k: &str| -> Option<String> {
        f.props.get(k).and_then(|v| match v {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }).filter(|s| !s.is_empty())
    };
    let number = |f: &Feature, k: &str| f.props.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().replace(',', ".").parse().ok())));
    let mut states = Vec::new();
    for (collection, features) in &data {
        let pipe = collection == "beheerleiding";
        for f in features {
            let Some(uri) = prop(f, "uri") else { continue };
            let name = prop(f, "naam").unwrap_or_default();
            let mut fields = BTreeMap::new();
            let label = prop(f, "stelsel").unwrap_or_default();
            let net = match label.rsplit_once(' ') {
                Some((n, code)) if Stelsel::parse(code).is_some() => n.to_string(),
                _ => label.clone(),
            };
            let stelsel = Stelsel::from_gwsw(&prop(f, "type").unwrap_or_default(), &prop(f, "stelseltype").unwrap_or_default());
            fields.insert("stelsel".to_string(), stelsel.told().to_string());
            if let Some(designed) = prop(f, "ontwerp") {
                fields.insert("bestaand".to_string(), if designed == "ja" { "nee" } else { "ja" }.into());
            }
            let mut shape = crate::compare::Shape::default();
            if pipe {
                fields.insert("rol".into(), "leiding".into());
                fields.insert("leiding".into(), name.clone());
                for (k, from) in [("van", "beginpunt"), ("naar", "eindpunt")] {
                    if let Some(v) = prop(f, from) {
                        fields.insert(k.into(), v);
                    }
                }
                if let Some(v) = number(f, "breedte_leiding") {
                    fields.insert("diameter".into(), format!("{v:.0}"));
                    if let Some(vorm) = Vorm::unless_round(&prop(f, "vorm_leiding").unwrap_or_default(), v, number(f, "hoogte_leiding")) {
                        fields.insert("vorm".into(), vorm.soort);
                        fields.extend(vorm.hoogte.map(|h| ("hoogte_leiding".to_string(), format!("{h:.0}"))));
                    }
                }
                if let Some(m) = prop(f, "materiaal_leiding").and_then(|m| Materiaal::parse(m.rsplit(['/', '#', ':']).next().unwrap_or(&m))) {
                    fields.insert("materiaal".into(), m.code().into());
                }
                for (k, from) in [("bob_van", "bob_beginpunt_leiding"), ("bob_naar", "bob_eindpunt_leiding")] {
                    if let Some(v) = number(f, from) {
                        fields.insert(k.into(), format!("{v:.3}"));
                    }
                }
                let Some((line, _)) = f.lines.first() else { continue };
                shape.points = line.iter().filter_map(|p| at(*p)).collect();
                shape.outline = vec![shape.points.iter().map(|p| [p[0], p[1], 0.0]).collect()];
                shape.length = line.windows(2).map(|w| Metric::from_metres(w[0]).distance(Metric::from_metres(w[1]))).sum();
            } else {
                fields.insert("rol".into(), "put".into());
                fields.insert("put".into(), name.clone());
                if let Some(z) = number(f, "maaiveldhoogte") {
                    fields.insert("maaiveld".into(), format!("{z:.3}"));
                }
                let b = number(f, "breedte_put");
                let l = number(f, "lengte_put");
                let round = match prop(f, "vorm_put") {
                    Some(form) => form.to_ascii_lowercase().contains("rond"),
                    None => !matches!((b, l), (Some(b), Some(l)) if (b - l).abs() > 0.5),
                };
                if let Some(b) = b {
                    fields.insert("breedte_put".into(), format!("{b:.0}"));
                }
                if let Some(l) = l {
                    fields.insert("lengte_put".into(), format!("{l:.0}"));
                }
                if prop(f, "vorm_put").is_some() {
                    fields.insert("vorm".into(), if round { "rond" } else { "rechthoekig" }.into());
                }
                let Some(p) = f.points.first().and_then(|p| at(*p)) else { continue };
                shape.points = vec![p];
                let r = b.unwrap_or(1000.0).max(l.unwrap_or(0.0)) / 2000.0;
                shape.outline = vec![match (round, b, l) {
                    (false, Some(b), Some(l)) => vec![[-l, -b], [l, -b], [l, b], [-l, b], [-l, -b]].into_iter().map(|[x, y]| [p[0] + x / 2000.0, p[1] + y / 2000.0, 0.0]).collect(),
                    _ => (0..=24).map(|i| {
                        let t = std::f64::consts::TAU * f64::from(i) / 24.0;
                        [p[0] + r * t.cos(), p[1] + r * t.sin(), 0.0]
                    }).collect(),
                }];
            }
            let kind = if pipe { "riool/leiding" } else { "riool/put" };
            let mut s = crate::compare::State::new(crate::identity::from_source(&uri), kind.into(), name, net, fields, std::collections::BTreeMap::from([(0, shape)]));
            s.source = Some(uri);
            states.push(s);
        }
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("GWSW").to_string();
    give_manholes_the_system_of_their_pipes(&mut states);
    turn_to_pipes(&mut states);
    Ok(crate::compare::Side { name, drawing: None, states, carries: Some(GWSW_CARRIES) })
}

fn give_manholes_the_system_of_their_pipes(states: &mut [crate::compare::State]) {
    let given = |s: &crate::compare::State| s.fields.get("stelsel").filter(|v| Stelsel::parse(v).is_some_and(Stelsel::is_given)).cloned();
    let mut of_pipes: HashMap<(String, String), String> = HashMap::new();
    for pipe in states.iter().filter(|s| s.kind == "riool/leiding") {
        let Some(system) = given(pipe) else { continue };
        for manhole in ["van", "naar"].iter().filter_map(|end| pipe.fields.get(*end)) {
            of_pipes.entry((pipe.group.clone(), manhole.clone())).or_insert_with(|| system.clone());
        }
    }
    for manhole in states.iter_mut().filter(|s| s.kind == "riool/put" && given(s).is_none()) {
        if let Some(system) = of_pipes.get(&(manhole.group.clone(), manhole.name.clone())) {
            manhole.set("stelsel", system.clone());
        }
    }
}

fn turn_to_pipes(states: &mut [crate::compare::State]) {
    let along: HashMap<(String, String), f64> = ["naar", "van"]
        .iter()
        .flat_map(|end| states.iter().filter(|s| s.kind == "riool/leiding").map(move |s| (end, s)))
        .filter_map(|(end, s)| {
            let pts = &s.shapes.get(&0)?.points;
            let (a, b) = if *end == "van" { (pts.first()?, pts.get(1)?) } else { (pts.iter().rev().nth(1)?, pts.last()?) };
            Some(((s.group.clone(), s.fields.get(*end)?.clone()), (b[1] - a[1]).atan2(b[0] - a[0])))
        })
        .collect();
    for s in states.iter_mut().filter(|s| s.fields.get("vorm").is_some_and(|v| v == "rechthoekig")) {
        let Some(&dir) = along.get(&(s.group.clone(), s.name.clone())) else { continue };
        let (cos, sin) = (dir.cos(), dir.sin());
        s.reshape(|shape| {
            let Some(c) = shape.points.first().copied() else { return };
            for ring in &mut shape.outline {
                for q in ring.iter_mut() {
                    let (x, y) = (q[0] - c[0], q[1] - c[1]);
                    *q = [c[0] + x * cos - y * sin, c[1] + x * sin + y * cos, q[2]];
                }
            }
        });
    }
}

type Who = (uuid::Uuid, Option<String>);

pub(super) fn gwsw_entity(e: &EntityType) -> bool {
    data_value(e, "riool").is_none() && data_value(e, "naam").is_some() && e.common().layer.contains("-RI-")
}

pub(super) fn is_manhole(e: &EntityType) -> bool {
    let kind = data_value(e, "type").unwrap_or_default().to_ascii_lowercase();
    ["RIOOLPUT", "DRAINAGE_PUT"].iter().any(|object| e.common().layer.contains(object)) || kind.contains("put") && !kind.contains("aansluit")
}

fn stated_otherwise(e: &EntityType, net: &Net, i: usize) -> Option<String> {
    let drawn = net.lengte(i);
    let stated = num(e, "lengte_leiding").filter(|stated| (stated - drawn).abs() > (0.01 * drawn).min(0.5))?;
    Some(t!("{} getekend {} m, opgegeven {} m", "{} drawn {} m, stated {} m", net.naam_leiding(i), dec(drawn, 2), dec(stated, 2)))
}

fn part_that_ends_loose(net: &Net, ends: [usize; 2], pipes: &[usize]) -> Option<usize> {
    let inserted = |p: usize| net.putten[p].identity.as_ref().is_none_or(|(_, source)| source.is_none());
    let beyond = |k: usize, p: usize| Some(&net.leidingen[k]).and_then(|l| if l.van == p { Some(l.naar) } else { (l.naar == p).then_some(l.van) });
    let ends_loose = |first: usize, end: usize| {
        let (mut seen, mut ahead) = (HashSet::from([first]), vec![beyond(first, end)]);
        while let Some(Some(p)) = ahead.pop() {
            if !inserted(p) {
                return false;
            }
            for &k in pipes {
                if beyond(k, p).is_some() && seen.insert(k) {
                    ahead.push(beyond(k, p));
                }
            }
        }
        true
    };
    ends.into_iter().flat_map(|end| pipes.iter().map(move |&k| (k, end))).find(|&(k, end)| beyond(k, end).is_some() && ends_loose(k, end)).map(|(k, _)| k)
}

fn lies_elsewhere(net: &Net, [from, to]: [usize; 2], line: &Route) -> bool {
    net.putten[from].xy.distance(line.start()) > 1.0 && net.putten[to].xy.distance(line.end()) > 1.0
}

fn nearest_way_through_own_manholes(net: &Net, [from, to]: [usize; 2], pipes: &[usize], line: &Route) -> Option<(f64, Vec<usize>)> {
    let own = |k: usize| net.putten[k].identity.as_ref().is_none_or(|(_, source)| source.is_none());
    let away = |k: usize| {
        let route = net.route(k);
        line.nearest(route.at(route.length() / 2.0)).away
    };
    let mut ways: HashMap<usize, (f64, Vec<usize>)> = HashMap::from([(from, (0.0, Vec::new()))]);
    let mut ends = vec![from];
    while let Some(here) = ends.pop() {
        let (so_far, way) = ways[&here].clone();
        for &k in pipes {
            let l = &net.leidingen[k];
            let Some(there) = [(l.van, l.naar), (l.naar, l.van)].into_iter().find_map(|(a, b)| (a == here).then_some(b)) else { continue };
            let in_all = so_far + away(k);
            if (there != to && !own(there)) || ways.get(&there).is_some_and(|(known, _)| *known <= in_all) {
                continue;
            }
            ways.insert(there, (in_all, way.iter().copied().chain([k]).collect()));
            if there != to {
                ends.push(there);
            }
        }
    }
    ways.remove(&to)
}

pub fn van_gwsw(opt: &super::CivielOptions, naam: Option<String>, exaggeration: Option<f64>, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let _turn = Turn::wait(tr("GWSW overnemen", "Take over GWSW"));
    let doc = super::document(&["riool", "rioolprofiel", "riooltoets", "tin"], &[])?;
    let sel: HashSet<Handle> = bridge::selection()?.into_iter().collect();
    let in_the_drawing: Vec<&EntityType> = doc
        .model_space_entities()
        .filter(|e| gwsw_entity(e) && vertices(e).len() >= 2 && (data_value(e, "beginpunt").is_some() || data_value(e, "bob_beginpunt_leiding").is_some() || data_value(e, "lengte_leiding").is_some() || e.common().layer.contains("LEIDING")))
        .collect();
    let mut pipe_ents: Vec<&EntityType> = in_the_drawing.iter().copied().filter(|e| sel.is_empty() || sel.contains(&e.common().handle)).collect();
    if pipe_ents.is_empty() {
        return Err(tr("geen GWSW-leidingen in de tekening (of de selectie): haal ze op met GIS_Q_GWSW of CIV_SEWER_IMPORT", "no GWSW pipes in the drawing (or the selection): fetch them with GIS_Q_GWSW or CIV_SEWER_IMPORT").into());
    }
    let mut clipped = HashSet::new();
    pipe_ents.retain(|e| match data_value(e, crate::riolering::CUT) {
        Some(mark) => {
            clipped.insert(mark);
            false
        }
        None => true,
    });
    let cut = clipped.len();
    let skipped = || t!(
        "{} afgeknipte leiding(en) overgeslagen. Vergroot het importgebied en lees de gegevens opnieuw in om de volledige leidingen te krijgen.",
        "Skipped {} clipped pipe(s). Enlarge the import area and import again to get the complete pipes.",
        cut
    );
    if pipe_ents.is_empty() {
        return Err(skipped());
    }
    progress(t!("{} GWSW-leidingen overnemen …", "Taking over {} GWSW pipes …", pipe_ents.len()));
    let ids = crate::identity::Identities::read(&doc, uuid::Uuid::nil());
    let who = |e: &EntityType| -> Who {
        let h = e.common().handle;
        (ids.get(h).object, ids.source(h).map(str::to_string))
    };
    let designed = |e: &EntityType| data_value(e, "ontwerp").as_deref() == Some("ja");
    let network = |e: &EntityType| -> Option<String> {
        data_value(e, "stelsel_uri").or_else(|| {
            let (dataset, label) = (data_value(e, "dataset").unwrap_or_default(), data_value(e, "stelsel").unwrap_or_default());
            (!dataset.is_empty() || !label.is_empty()).then(|| format!("[{dataset}] {label}"))
        })
    };
    let own_system = |e: &EntityType| -> Option<Stelsel> {
        let (kind, stelseltype) = (data_value(e, "type").unwrap_or_default(), data_value(e, "stelseltype").unwrap_or_default());
        Some(Stelsel::from_gwsw(&kind, &stelseltype)).filter(|s| s.is_given())
    };
    let put_ents: Vec<&EntityType> = doc.model_space_entities().filter(|e| gwsw_entity(e) && matches!(e, EntityType::Circle(_) | EntityType::Insert(_)) && is_manhole(e)).collect();
    struct Raw {
        naam: String,
        xy: Metric,
        maaiveld: Option<f64>,
        maat: Option<[f64; 2]>,
        handle: Handle,
        design: bool,
        who: Who,
        network: Option<String>,
        system: Option<Stelsel>,
    }
    let mut raw_puts: Vec<Raw> = Vec::new();
    for e in &put_ents {
        let Some(c) = centre(e) else { continue };
        raw_puts.push(Raw {
            naam: data_value(e, "naam").unwrap_or_default(),
            xy: ctx.metric_at(c),
            maaiveld: num(e, "maaiveldhoogte"),
            maat: gwsw::manhole_size(num(e, "breedte_put"), num(e, "lengte_put"), data_value(e, "vorm_put").as_deref()),
            handle: e.common().handle,
            design: designed(e),
            who: who(e),
            network: network(e),
            system: own_system(e),
        });
    }
    raw_puts.sort_by_key(|p| p.who.1.is_none());
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum End {
        Raw(usize),
        Old(usize, usize),
        Undrawn(usize),
    }
    fn namespace(uri: &str) -> Option<&str> {
        let separator = uri.find('#').or_else(|| uri.rfind('/'))?;
        let base = &uri[..=separator];
        (!base.ends_with("://")).then_some(base)
    }
    #[derive(Clone, Copy)]
    struct Origin<'a> {
        system: Option<Stelsel>,
        network: Option<&'a str>,
        namespace: Option<&'a str>,
    }
    impl Origin<'_> {
        fn is_known(&self) -> bool {
            self.network.is_some() || self.namespace.is_some()
        }

        fn same_as(&self, other: &Origin<'_>) -> Option<bool> {
            if let Some((a, b)) = self.network.zip(other.network) {
                return Some(a == b);
            }
            let (a, b) = self.namespace.zip(other.namespace)?;
            if a != b {
                return (a.ends_with('#') && b.ends_with('#')).then_some(false);
            }
            self.fits_system(other).then_some(true)
        }

        fn fits_system(&self, other: &Origin<'_>) -> bool {
            self.system.zip(other.system).is_none_or(|(a, b)| a == b)
        }

        fn home(&self) -> (Option<Stelsel>, Option<String>) {
            match self.network {
                Some(network) => (None, Some(network.to_string())),
                None => (self.system, self.namespace.map(str::to_string)),
            }
        }
    }
    struct Manhole<'a> {
        end: End,
        source: Option<&'a str>,
        name: Option<&'a str>,
        xy: Metric,
        origin: Origin<'a>,
        pipes: Vec<Origin<'a>>,
    }
    impl Manhole<'_> {
        fn is_same_as(&self, other: &Manhole<'_>) -> bool {
            self.xy.distance(other.xy) < 0.01
                && self.name.zip(other.name).is_none_or(|(a, b)| a == b)
                && self.source.zip(other.source).is_none_or(|(a, b)| a == b)
                && self.origin.same_as(&other.origin).unwrap_or_else(|| self.origin.fits_system(&other.origin))
        }
    }
    struct PipeEnd<'a> {
        id: Option<uuid::Uuid>,
        name: Option<&'a str>,
        xy: Metric,
        origin: Origin<'a>,
    }
    impl PipeEnd<'_> {
        fn votes_for(&self, m: &Manhole<'_>) -> i32 {
            let vote = |verdict: Option<bool>| verdict.map_or(0, |yes| if yes { 1 } else { -1 });
            let name = self.name.zip(m.name).map(|(a, b)| a == b);
            if name == Some(false) {
                return 0;
            }
            let place = match m.xy.distance(self.xy) {
                away if away < 0.01 => 2,
                away if away < 1.0 => 1,
                _ => -1,
            };
            let origin = m.origin.same_as(&self.origin).or_else(|| m.pipes.iter().any(|p| p.same_as(&self.origin) == Some(true)).then_some(true));
            vote(name) + place + vote(origin)
        }
    }
    struct Undrawn {
        id: Option<uuid::Uuid>,
        name: Option<String>,
        xy: Metric,
        home: (Option<Stelsel>, Option<String>),
    }
    impl Undrawn {
        fn is_same_as(&self, other: &Undrawn) -> bool {
            if let Some((a, b)) = self.id.zip(other.id) {
                return a == b;
            }
            self.home == other.home
                && match self.name.as_ref().zip(other.name.as_ref()) {
                    Some((a, b)) => a == b,
                    None => self.xy.distance(other.xy) < 0.01,
                }
        }
    }
    #[derive(Default)]
    struct Manholes<'a> {
        all: Vec<Manhole<'a>>,
        by_id: HashMap<uuid::Uuid, End>,
        by_name: HashMap<&'a str, Vec<usize>>,
        cells: HashMap<(i64, i64), Vec<usize>>,
    }
    impl<'a> Manholes<'a> {
        fn add(&mut self, manhole: Manhole<'a>) {
            let i = self.all.len();
            if let Some(name) = manhole.name {
                self.by_name.entry(name).or_default().push(i);
            }
            self.cells.entry(manhole.xy.metres().map(|v| v.floor() as i64).into()).or_default().push(i);
            self.all.push(manhole);
        }

        fn near(&self, at: Metric) -> impl Iterator<Item = usize> + '_ {
            let [x, y] = at.metres().map(|v| v.floor() as i64);
            (x - 1..=x + 1).flat_map(move |x| (y - 1..=y + 1).map(move |y| (x, y))).filter_map(|cell| self.cells.get(&cell)).flatten().copied()
        }

        fn same_as(&self, manhole: &Manhole<'_>) -> Option<End> {
            self.near(manhole.xy).map(|i| &self.all[i]).find(|m| m.is_same_as(manhole)).map(|m| m.end)
        }

        fn told_by_another_dataset(&self, pipe: &PipeEnd<'_>) -> Option<End> {
            let name = pipe.name?;
            let in_its_place = |m: &&Manhole<'_>| m.name == Some(name) && m.xy.distance(pipe.xy) < 1.0 && m.origin.fits_system(&pipe.origin);
            let mut there = self.near(pipe.xy).map(|i| &self.all[i]).filter(in_its_place);
            there.next().filter(|_| there.next().is_none()).map(|m| m.end)
        }

        fn at(&self, pipe: &PipeEnd<'_>) -> Result<Option<End>, String> {
            if let Some(id) = pipe.id {
                return Ok(self.by_id.get(&id).copied().or_else(|| self.told_by_another_dataset(pipe)));
            }
            let around = self.near(pipe.xy).filter(|&i| pipe.name.is_none() || self.all[i].name.is_none());
            let named = pipe.name.and_then(|name| self.by_name.get(name)).into_iter().flatten().copied();
            let candidates: Vec<(i32, &Manhole)> = around.chain(named).map(|i| (pipe.votes_for(&self.all[i]), &self.all[i])).filter(|(votes, _)| *votes > 0).collect();
            let most = candidates.iter().map(|(votes, _)| *votes).max();
            let best: Vec<&Manhole> = candidates.into_iter().filter(|(votes, _)| Some(*votes) == most).map(|(_, m)| m).collect();
            if let (Some(name), true) = (pipe.name, best.iter().filter(|m| m.name.is_some()).count() > 1) {
                return Err(t!(
                    "Meer dan één put heet {}. Geef in de bron aan op welke put de leiding aansluit.",
                    "More than one manhole is named {}. Specify the connected manhole in the source.",
                    name
                ));
            }
            Ok(best.into_iter().min_by(|a, b| a.xy.distance(pipe.xy).total_cmp(&b.xy.distance(pipe.xy))).map(|m| m.end))
        }
    }
    struct Taken {
        group: usize,
        stelsel: Stelsel,
        labels: Vec<String>,
        net: Net,
        at: HashMap<End, usize>,
        puts: Vec<Option<Who>>,
        pipes: Vec<Option<Who>>,
        auto: Vec<bool>,
        given: Vec<usize>,
        rising: BTreeSet<usize>,
        turned_before: BTreeSet<usize>,
        earlier: Vec<usize>,
    }
    let existing = lees(&doc, &ctx);
    let who_of = |h: Option<Handle>| h.map(|h| (ids.get(h).object, ids.source(h).map(str::to_string)));
    let mut manholes = Manholes::default();
    for (n, g) in existing.iter().enumerate() {
        let mut pipes = vec![Vec::new(); g.net.putten.len()];
        for (l, h) in g.net.leidingen.iter().zip(&g.leiding_handles) {
            let origin = Origin { system: Some(l.stelsel).filter(|s| s.is_given()), network: l.stelsel_iri.as_deref(), namespace: h.and_then(|h| ids.source(h)).and_then(namespace) };
            for k in [l.van, l.naar] {
                pipes[k].push(origin);
            }
        }
        for (k, (p, pipes)) in g.net.putten.iter().zip(pipes).enumerate() {
            let Some(h) = g.put_handles[k] else { continue };
            let end = End::Old(n, k);
            manholes.by_id.entry(ids.get(h).object).or_insert(end);
            let origin = Origin { system: Some(p.stelsel).filter(|s| s.is_given()), network: p.stelsel_iri.as_deref(), namespace: ids.source(h).and_then(namespace) };
            if ids.source(h).is_some() || origin.is_known() || pipes.iter().any(Origin::is_known) {
                manholes.add(Manhole { end, source: ids.source(h), name: Some(p.gwsw_naam()), xy: p.xy, origin, pipes });
            }
        }
    }
    let mut drawn_again = Vec::new();
    for (i, p) in raw_puts.iter().enumerate() {
        let manhole = Manhole {
            end: End::Raw(i),
            source: p.who.1.as_deref(),
            name: Some(p.naam.as_str()).filter(|n| !n.is_empty()),
            xy: p.xy,
            origin: Origin { system: p.system, network: p.network.as_deref(), namespace: p.who.1.as_deref().and_then(namespace) },
            pipes: Vec::new(),
        };
        let same = manholes.same_as(&manhole);
        manholes.by_id.entry(p.who.0).or_insert(same.unwrap_or(manhole.end));
        match same {
            Some(end) => drawn_again.push((end, p.handle)),
            None => manholes.add(manhole),
        }
    }
    let stelsel_of = |e: &EntityType| own_system(e).unwrap_or(Stelsel::NietOpgegeven);
    let end_id = |e: &EntityType, key: &str| data_value(e, key).and_then(|v| uuid::Uuid::parse_str(&v).ok());
    let mut groups = Vec::new();
    let mut earlier_groups = HashMap::new();
    fn root(joined: &mut [usize], mut i: usize) -> usize {
        while joined[i] != i {
            joined[i] = joined[joined[i]];
            i = joined[i];
        }
        i
    }
    fn join(joined: &mut [usize], a: usize, b: usize) {
        let (a, b) = (root(joined, a), root(joined, b));
        joined[a.max(b)] = a.min(b);
    }
    let mut first_at = HashMap::new();
    let mut undrawn: Vec<Undrawn> = Vec::new();
    let mut pipe_ends: Vec<[End; 2]> = Vec::new();
    let taken_before: HashMap<uuid::Uuid, (usize, usize)> = existing.iter().enumerate()
        .flat_map(|(n, g)| g.leiding_handles.iter().enumerate().filter_map(move |(k, h)| Some(((*h)?, (n, k)))))
        .map(|(h, pipe)| (ids.get(h).object, pipe)).collect();
    let without_source: Vec<Vec<usize>> = existing.iter().map(|g| (0..g.net.leidingen.len()).filter(|&k| g.leiding_handles[k].is_none_or(|h| ids.source(h).is_none())).collect()).collect();
    let (mut met, mut changed_since, mut superseded) = (Vec::new(), Vec::new(), Vec::new());
    for e in pipe_ents {
        let line = route_of(&ctx, e);
        let system = stelsel_of(e);
        let home = network(e);
        let origin = Origin { system: own_system(e), network: home.as_deref(), namespace: ids.source(e.common().handle).and_then(namespace) };
        let mut end_at = |name: &str, id: &str, xy| -> Result<End, String> {
            let (id, name) = (end_id(e, id), data_value(e, name));
            if let Some(end) = manholes.at(&PipeEnd { id, name: name.as_deref(), xy, origin })? {
                return Ok(end);
            }
            let node = Undrawn { id, name, xy, home: origin.home() };
            let i = undrawn.iter().position(|u| u.is_same_as(&node)).unwrap_or(undrawn.len());
            match undrawn.get_mut(i) {
                Some(known) => {
                    known.id = known.id.or(node.id);
                    known.name = known.name.take().or(node.name);
                }
                None => undrawn.push(node),
            }
            Ok(End::Undrawn(i))
        };
        let ends = [end_at("beginpunt", "beginpunt_id", line.start())?, end_at("eindpunt", "eindpunt_id", line.end())?];
        if let Some(&(n, k)) = taken_before.get(&ids.get(e.common().handle).object) {
            let (net, l) = (&existing[n].net, &existing[n].net.leidingen[k]);
            let (van, naar) = (End::Old(n, l.van), End::Old(n, l.naar));
            let connects_the_same = ends == [van, naar] || ends == [naar, van];
            let [start, end] = if ends == [van, naar] { [l.van, l.naar] } else { [l.naar, l.van] };
            if !l.bends.is_empty() || !connects_the_same || lies_elsewhere(net, [start, end], &line) {
                changed_since.push(net.naam_leiding(k));
                superseded.push(e.common().handle);
                continue;
            }
        }
        met.push((e, line, ends, (system, origin.network.or(origin.namespace).map(str::to_string))));
    }
    let mut same_pipe: HashMap<(usize, usize), Who> = HashMap::new();
    let mut given_away: HashSet<(usize, usize)> = HashSet::new();
    let without_their_source = |e: &EntityType, ends: &[End; 2], settled: &HashSet<Handle>, given_away: &HashSet<(usize, usize)>| -> Option<(usize, [usize; 2], Vec<usize>)> {
        let [End::Old(n, from), End::Old(m, to)] = *ends else { return None };
        let h = e.common().handle;
        if n != m || from == to || settled.contains(&h) || ids.source(h).is_none() || taken_before.contains_key(&ids.get(h).object) {
            return None;
        }
        let net = &existing[n].net;
        let free: Vec<usize> = without_source[n].iter().copied().filter(|&k| net.leidingen[k].stelsel_iri.is_some() && net.leidingen[k].stands_for.is_empty() && !given_away.contains(&(n, k))).collect();
        Some((n, [from, to], free))
    };
    let in_parts = |(e, line, ends, _): &(&EntityType, Route, [End; 2], _), settled: &HashSet<Handle>, given_away: &HashSet<(usize, usize)>| -> Option<(f64, Vec<(usize, usize)>)> {
        let (n, between, free) = without_their_source(e, ends, settled, given_away)?;
        let (away, parts) = nearest_way_through_own_manholes(&existing[n].net, between, &free, line)?;
        Some((away, parts.into_iter().map(|k| (n, k)).collect()))
    };
    let mut stand_for: HashMap<uuid::Uuid, Vec<(usize, usize)>> = HashMap::new();
    for (n, g) in existing.iter().enumerate() {
        for (k, l) in g.net.leidingen.iter().enumerate() {
            for source in &l.stands_for {
                stand_for.entry(*source).or_default().push((n, k));
            }
        }
    }
    let id_of = |e: &EntityType| ids.get(e.common().handle).object;
    let mut found: Vec<(usize, Vec<(usize, usize)>)> = met.iter().enumerate().filter(|(_, (e, ..))| !taken_before.contains_key(&id_of(e))).filter_map(|(i, (e, ..))| Some((i, stand_for.get(&id_of(e))?.clone()))).collect();
    let mut settled: HashSet<Handle> = found.iter().map(|(i, _)| met[*i].0.common().handle).collect();
    let pending: Vec<&EntityType> = in_the_drawing.iter().copied().filter(|e| !taken_before.contains_key(&id_of(e)) && !stand_for.contains_key(&id_of(e))).collect();
    let could_run_between = |e: &EntityType, [a, b]: [End; 2]| {
        let (line, home) = (route_of(&ctx, e), network(e));
        let origin = Origin { system: own_system(e), network: home.as_deref(), namespace: ids.source(e.common().handle).and_then(namespace) };
        let could_end_in = |name: &str, id: &str, xy, manhole: End| {
            manholes.at(&PipeEnd { id: end_id(e, id), name: data_value(e, name).as_deref(), xy, origin }).unwrap_or(Some(manhole)) == Some(manhole)
        };
        [(a, b), (b, a)].into_iter().any(|(start, end)| could_end_in("beginpunt", "beginpunt_id", line.start(), start) && could_end_in("eindpunt", "eindpunt_id", line.end(), end))
    };
    let has_a_rival = |e: &EntityType, ends: [End; 2]| pending.iter().any(|other| id_of(other) != id_of(e) && could_run_between(other, ends));
    let undecided: Vec<&EntityType> = met.iter().filter(|one| in_parts(one, &settled, &given_away).is_some() && has_a_rival(one.0, one.2)).map(|(e, ..)| *e).collect();
    settled.extend(undecided.iter().map(|e| e.common().handle));
    while let Some((i, (_, parts))) = met.iter().enumerate().filter_map(|(i, one)| Some((i, in_parts(one, &settled, &given_away)?))).min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0)) {
        given_away.extend(parts.iter().copied());
        settled.insert(met[i].0.common().handle);
        found.push((i, parts));
    }
    let mut joined_by_you = Vec::new();
    let mut still_straight = Vec::new();
    let mut incomplete = Vec::new();
    let told = |e: &EntityType, ends: &[End; 2], parts: &[(usize, usize)]| {
        let names = parts.iter().map(|&(n, k)| existing[n].net.naam_leiding(k)).collect::<Vec<_>>().join(" + ");
        let mut open_at: Vec<String> = ends.iter().zip(["beginpunt", "eindpunt"]).map(|(end, key)| if let End::Old(n, p) = *end { existing[n].net.putten[p].naam.clone() } else { data_value(e, key).unwrap_or_default() }).collect();
        for &(n, k) in parts {
            let (net, l) = (&existing[n].net, &existing[n].net.leidingen[k]);
            for name in [l.van, l.naar].map(|p| net.putten[p].naam.clone()) {
                match open_at.iter().position(|open| *open == name) {
                    Some(i) => drop(open_at.remove(i)),
                    None => open_at.push(name),
                }
            }
        }
        t!("van {} alleen {}, het stuk tussen {} ontbreekt", "of {} only {}, the piece between {} is missing", data_value(e, "naam").unwrap_or_default(), names, open_at.join(tr(" en ", " and ")))
    };
    let mut half_there = HashSet::new();
    for (e, _, ends, _) in &met {
        let Some((n, between, free)) = without_their_source(e, ends, &settled, &given_away) else { continue };
        if let Some(part) = part_that_ends_loose(&existing[n].net, between, &free) {
            incomplete.push(told(e, ends, &[(n, part)]));
            half_there.insert(e.common().handle);
        }
    }
    for (i, parts) in found {
        let (e, line, ends, _) = &met[i];
        let whole = match *ends {
            [End::Old(n, from), End::Old(m, to)] if n == m => {
                let here: Vec<usize> = parts.iter().filter(|(at, _)| *at == n).map(|&(_, k)| k).collect();
                let joined_to_another = here.iter().any(|&k| existing[n].net.leidingen[k].stands_for.len() > 1);
                joined_to_another || nearest_way_through_own_manholes(&existing[n].net, [from, to], &here, line).is_some()
            }
            _ => parts.iter().any(|&(n, k)| existing[n].net.leidingen[k].stands_for.len() > 1),
        };
        if !whole {
            incomplete.push(told(e, ends, &parts));
            superseded.push(e.common().handle);
            continue;
        }
        if let [(n, only)] = parts[..] {
            let (net, l) = (&existing[n].net, &existing[n].net.leidingen[only]);
            let (van, naar) = (End::Old(n, l.van), End::Old(n, l.naar));
            let start_to_end = if *ends == [van, naar] { Some([l.van, l.naar]) } else { (*ends == [naar, van]).then_some([l.naar, l.van]) };
            if let Some(start_to_end) = start_to_end.filter(|_| l.stands_for.len() < 2) {
                same_pipe.insert((n, only), who(e));
                if l.bends.is_empty() && !lies_elsewhere(net, start_to_end, line) {
                    continue;
                }
            }
            changed_since.push(net.naam_leiding(only));
        } else {
            let names = parts.iter().map(|&(n, k)| existing[n].net.naam_leiding(k)).collect::<Vec<_>>().join(" + ");
            let drawn: f64 = parts.iter().map(|&(n, k)| existing[n].net.route(k).length()).sum();
            let straight = parts.iter().all(|&(n, k)| existing[n].net.leidingen[k].bends.is_empty());
            let in_its_place = matches!(*ends, [End::Old(n, from), End::Old(_, to)] if !lies_elsewhere(&existing[n].net, [from, to], line));
            if straight && in_its_place && !line.bends().is_empty() && (line.length() - drawn).abs() > 0.01 {
                still_straight.push(t!("{} (getekend {} m, in de bron {} m)", "{} ({} m as drawn, {} m in the source)", names, dec(drawn, 2), dec(line.length(), 2)));
            } else {
                joined_by_you.push(names);
            }
        }
        superseded.push(e.common().handle);
    }
    met.retain(|(e, ..)| !superseded.contains(&e.common().handle) && !half_there.contains(&e.common().handle) && !undecided.iter().any(|one| one.common().handle == e.common().handle));
    let mut stayed = String::new();
    if !changed_since.is_empty() {
        stayed.push_str(&t!("; {} leiding(en) stonden al in de tekening en bleven zoals ze zijn: {}", "; {} pipe(s) were in the drawing already and stay as they are: {}", changed_since.len(), first_few(&changed_since)));
    }
    if !joined_by_you.is_empty() {
        stayed.push_str(&t!("; {} leiding(en) lopen in de tekening via een put die u hebt ingevoegd en bleven zo: {}", "; {} pipe(s) run through a manhole you inserted and stay that way: {}", joined_by_you.len(), first_few(&joined_by_you)));
    }
    if !still_straight.is_empty() {
        stayed.push_str(&t!(
            "; {} leiding(en) met een put die u hebt ingevoegd bleven recht, terwijl de bron bochten heeft: {}. Wilt u de bochten, ontgrendel dan zo nodig de laag, wis die delen en de ingevoegde put, lees GWSW opnieuw in, voer CIV_SEWER_GWSW opnieuw uit en voeg de put daarna weer in met CIV_SEWER_UPDATE INVOEGEN=",
            "; {} pipe(s) with a manhole you inserted stayed straight, while the source has bends: {}. To get the bends, unlock the layer if needed, erase those parts and the inserted manhole, read GWSW again, run CIV_SEWER_GWSW again and then insert the manhole again with CIV_SEWER_UPDATE INVOEGEN=",
            still_straight.len(), first_few(&still_straight)
        ));
        api::note("recht_gebleven", still_straight);
    }
    if !incomplete.is_empty() {
        stayed.push_str(&t!(
            "; {} leiding(en) staan maar voor een deel in de tekening en bleven zo: {}. Wilt u de hele leiding terug, wis dan ook dat deel, met de put die u hebt ingevoegd (ontgrendel zo nodig de laag), en lees GWSW opnieuw in",
            "; {} pipe(s) are only partly in the drawing and stay that way: {}. To get the whole pipe back, erase that part too, with the manhole you inserted (unlock its layer if needed), and read GWSW again",
            incomplete.len(), first_few(&incomplete)
        ));
        api::note("deels_aanwezig", incomplete);
    }
    if !undecided.is_empty() {
        let names: Vec<String> = undecided.iter().map(|e| data_value(e, "naam").unwrap_or_default()).collect();
        stayed.push_str(&t!(
            "; {} leiding(en) uit de bron zijn niet overgenomen en blijven als bronlijn staan: {}. De bron heeft meer dan één leiding tussen die putten, en in de tekening staat er een die een eerdere versie heeft opgedeeld of samengevoegd zonder vast te leggen welke. Ontgrendel zo nodig de laag, wis die leiding met haar delen, voer CIV_SEWER_GWSW opnieuw uit en voeg de put daarna weer in met INVOEGEN=",
            "; {} pipe(s) of the source were not taken over and stay as source lines: {}. The source has more than one pipe between those manholes, and the drawing has one that an earlier version divided or joined without recording which. Unlock its layer if needed, erase that pipe with its parts, run CIV_SEWER_GWSW again and then insert the manhole again with INVOEGEN=",
            names.len(), first_few(&names)
        ));
        api::note("onbeslist", names);
    }
    let mut taking = Vec::new();
    for (e, _, ends, group) in met {
        taking.push(e);
        groups.push(group);
        pipe_ends.push(ends);
    }
    if taking.is_empty() {
        bridge::remove_replaced(tr("GWSW overnemen", "Take over GWSW"), &original_layers(&doc, superseded)?)?;
        return Ok(t!("Geen nieuwe GWSW-leidingen over te nemen{}.", "No new GWSW pipes to take over{}.", stayed));
    }
    let mut joined: Vec<usize> = (0..taking.len()).collect();
    for (group, ends) in pipe_ends.iter().enumerate() {
        for end in ends {
            let other = *first_at.entry(*end).or_insert(group);
            join(&mut joined, group, other);
            if let End::Old(n, _) = *end {
                let other = *earlier_groups.entry(n).or_insert(group);
                join(&mut joined, group, other);
            }
        }
    }
    let attached: HashSet<usize> = earlier_groups.values().map(|&g| root(&mut joined, g)).collect();
    let mut fresh = HashMap::new();
    for (group, key) in groups.into_iter().enumerate() {
        if !attached.contains(&root(&mut joined, group)) {
            let other = *fresh.entry(key).or_insert(group);
            join(&mut joined, group, other);
        }
    }
    let mut nets: Vec<Taken> = Vec::new();
    let mut used: HashSet<Handle> = superseded.into_iter().collect();
    let mut no_bob = [0usize; 2];
    let mut one_bob = [0usize; 2];
    let mut suffixed = 0;
    let (mut with_bends, mut bent_again) = (0usize, 0usize);
    let mut other_length = Vec::new();
    let unique = |net: &Net, naam: &str| -> String {
        let mut unique = naam.to_string();
        let mut k = 2;
        while net.putten.iter().any(|p| p.naam == unique) {
            unique = format!("{naam}_{k}");
            k += 1;
        }
        unique
    };
    for (group, (e, ends)) in taking.into_iter().zip(pipe_ends).enumerate() {
        let stelsel = stelsel_of(e);
        let design = designed(e);
        let key = network(e);
        let together = root(&mut joined, group);
        let at = match nets.iter().position(|t| t.group == together) {
            Some(i) => i,
            None => {
                let mut t = Taken { group: together, stelsel, labels: Vec::new(), net: Net::default(), at: HashMap::new(), puts: Vec::new(), pipes: Vec::new(), auto: Vec::new(), given: Vec::new(), rising: BTreeSet::new(), turned_before: BTreeSet::new(), earlier: Vec::new() };
                let mut merged: Vec<usize> = Vec::new();
                for (&n, &g) in &earlier_groups {
                    if root(&mut joined, g) == together {
                        merged.push(n);
                    }
                }
                merged.sort_unstable();
                for n in merged {
                    let g = &existing[n];
                    let offset = t.net.putten.len();
                    for (k, p) in g.net.putten.iter().enumerate() {
                        let mut p = p.clone();
                        let who = who_of(g.put_handles[k]);
                        let naam = unique(&t.net, &p.naam);
                        if naam != p.naam {
                            let previous = std::mem::replace(&mut p.naam, naam);
                            if who.as_ref().is_some_and(|w| w.1.is_some()) {
                                p.bron_naam.get_or_insert(previous);
                            }
                            suffixed += 1;
                        }
                        t.at.insert(End::Old(n, k), t.net.putten.len());
                        t.puts.push(who);
                        t.net.putten.push(p);
                    }
                    for (k, l) in g.net.leidingen.iter().enumerate() {
                        let mut l = l.clone();
                        if same_pipe.contains_key(&(n, k)) {
                            l.stands_for.clear();
                        }
                        l.van += offset;
                        l.naar += offset;
                        if l.bestaand {
                            t.turned_before.extend(l.turned.then(|| t.net.leidingen.len()));
                            l = l.as_in_the_source();
                            t.rising.extend(l.rises().then(|| t.net.leidingen.len()));
                        } else {
                            t.given.push(t.net.leidingen.len());
                        }
                        t.net.leidingen.push(l);
                        t.pipes.push(same_pipe.get(&(n, k)).cloned().or_else(|| who_of(g.leiding_handles[k])));
                        t.auto.push(g.verhang_auto[k]);
                    }
                    t.earlier.push(n);
                }
                nets.push(t);
                nets.len() - 1
            }
        };
        let taken = &mut nets[at];
        if !taken.stelsel.is_given() {
            taken.stelsel = stelsel;
        }
        if let Some(label) = data_value(e, "stelsel").filter(|l| !l.is_empty() && !taken.labels.contains(l)) {
            taken.labels.push(label);
        }
        let mut find = |end: End, t: &mut Taken| -> usize {
            if let Some(&i) = t.at.get(&end) {
                return i;
            }
            let (naam, xy, mv, maat, put_design, put_who, home, system) = match end {
                End::Raw(i) => {
                    let r = &raw_puts[i];
                    used.insert(r.handle);
                    (r.naam.clone(), r.xy, r.maaiveld, r.maat, r.design, Some(r.who.clone()), r.network.clone(), r.system.unwrap_or(stelsel))
                }
                End::Undrawn(i) => {
                    let u = &undrawn[i];
                    (u.name.clone().unwrap_or_else(|| format!("K{}", t.net.putten.len() + 1)), u.xy, None, None, design, u.id.map(|id| (id, None)), key.clone(), stelsel)
                }
                End::Old(..) => unreachable!("an earlier sewer is copied whole before its pipes are joined"),
            };
            let numbered = match end {
                End::Undrawn(i) => undrawn[i].name.is_some(),
                _ => !naam.is_empty(),
            };
            let unique = unique(&t.net, &naam);
            let renamed = unique != naam;
            suffixed += usize::from(renamed);
            let mut p = Put::new(unique, xy, system, maat);
            if numbered && (renamed || put_who.as_ref().is_none_or(|w| w.1.is_none())) {
                p.bron_naam = Some(naam);
            }
            p.maaiveld = mv;
            p.bestaand = !put_design;
            p.maaiveld_vast = mv.is_some() && p.bestaand;
            if p.maaiveld_vast {
                p.maaiveld_referentie = HeightReference::nap();
            }
            p.stelsel_iri = home;
            t.net.putten.push(p);
            t.at.insert(end, t.net.putten.len() - 1);
            t.puts.push(put_who);
            t.net.putten.len() - 1
        };
        let van = find(ends[0], taken);
        let naar = find(ends[1], taken);
        let bends = route_of(&ctx, e).bends();
        let id = who(e);
        if let Some(i) = taken.pipes.iter().position(|p| p.as_ref().is_some_and(|p| p.0 == id.0)) {
            used.insert(e.common().handle);
            let l = &mut taken.net.leidingen[i];
            bent_again += usize::from(!bends.is_empty());
            l.bends = bends;
            if l.van != van {
                l.bends.reverse();
            }
            other_length.extend(stated_otherwise(e, &taken.net, i));
            continue;
        }
        if van == naar {
            continue;
        }
        let dn = num(e, "breedte_leiding").filter(|d| *d >= 50.0).unwrap_or(300.0);
        let mat = data_value(e, "materiaal_leiding").and_then(|m| Materiaal::parse(&m)).unwrap_or(Materiaal::Beton);
        if stelsel.is_given() {
            for k in [van, naar] {
                let p = &mut taken.net.putten[k];
                if !p.stelsel.is_given() {
                    p.stelsel = stelsel;
                }
            }
        }
        let mut l = Leiding::new(van, naar, dn, mat, stelsel);
        with_bends += usize::from(!bends.is_empty());
        l.bends = bends;
        l.vorm = Vorm::of_entity(e, dn, "vorm_leiding");
        l.keep_source_kind(&data_value(e, "type").unwrap_or_default());
        l.stelsel_iri = key.clone();
        l.bestaand = !design;
        let estimated = |k: &str| data_value(e, k).is_some_and(|w| w.contains("Schatting"));
        let per_end = data_value(e, "wijze_inwinning_bob_begin").is_some() || data_value(e, "wijze_inwinning_bob_eind").is_some();
        let geschat = if per_end { [estimated("wijze_inwinning_bob_begin"), estimated("wijze_inwinning_bob_eind")] } else { [estimated("wijze_van_inwinning"); 2] };
        match (num(e, "bob_beginpunt_leiding"), num(e, "bob_eindpunt_leiding")) {
            (Some(b0), Some(b1)) => {
                l.bob_van = Some(b0);
                l.bob_naar = Some(b1);
                l.bob_referentie = HeightReference::nap();
                l.bob_geschat = geschat;
                if design {
                    taken.given.push(taken.net.leidingen.len());
                }
            }
            (None, None) => {
                no_bob[usize::from(design)] += 1;
            }
            (b0, b1) => {
                one_bob[usize::from(design)] += 1;
                if design {
                    l.bob_gegeven = [b0, b1];
                } else {
                    (l.bob_van, l.bob_naar) = (b0, b1);
                }
                l.bob_referentie = HeightReference::nap();
                l.bob_geschat = geschat;
            }
        }
        taken.rising.extend(l.rises().then(|| taken.net.leidingen.len()));
        taken.net.leidingen.push(l);
        other_length.extend(stated_otherwise(e, &taken.net, taken.net.leidingen.len() - 1));
        taken.auto.push(true);
        taken.pipes.push(Some(id));
        used.insert(e.common().handle);
    }
    used.extend(drawn_again.into_iter().filter(|(end, _)| nets.iter().any(|t| t.at.contains_key(end))).map(|(_, handle)| handle));
    let raw_by_id: HashMap<uuid::Uuid, &Raw> = raw_puts.iter().map(|p| (p.who.0, p)).collect();
    let put_of_label = |e: &EntityType| -> Option<&Raw> {
        let id = ids.get(e.common().handle).object;
        if raw_by_id.contains_key(&id) || manholes.by_id.contains_key(&id) {
            return raw_by_id.get(&id).copied();
        }
        let (naam, home) = (data_value(e, "naam")?, network(e));
        let EntityType::Text(text) = e else { return None };
        let at = ctx.metric_at([text.insertion_point.x, text.insertion_point.y]);
        let away = |p: &Raw| p.xy.distance(at);
        raw_puts.iter().filter(|p| p.naam == naam && p.network == home).min_by(|p, q| away(p).total_cmp(&away(q)))
    };
    let old_labels: Vec<Handle> = doc
        .model_space_entities()
        .filter(|e| matches!(e, EntityType::Text(_)) && gwsw_entity(e) && put_of_label(e).is_some_and(|p| used.contains(&p.handle)))
        .map(|e| e.common().handle)
        .collect();
    let mut views = if earlier_groups.is_empty() { HashMap::new() } else { sewer_views(&doc) };
    let mut replaced = Vec::new();
    let mut msgs = Vec::new();
    let mut opt_n = opt.clone();
    opt_n.nlcs.status = nlcs::Status::N;
    let ctx_n = Ctx::new(&opt_n)?;
    let several = nets.len() > 1;
    let mut new_ground = None;
    let terrains = Terrains::of(&doc);
    let mut prepared = Vec::new();
    let mut sources = BTreeSet::<String>::new();
    let mut names: Vec<String> = existing.iter().map(|g| g.net.naam.clone()).collect();
    let mut joined_to = 0;
    for Taken { stelsel: s, mut labels, mut net, puts, pipes, auto, given, rising, turned_before, earlier, at, .. } in nets {
        let name = match earlier.first() {
            Some(&n) => existing[n].net.naam.clone(),
            None => {
                let base = match &naam {
                    Some(n) if several && s.is_given() => format!("{n} {}", s.code()),
                    Some(n) => n.clone(),
                    None if !s.is_given() => "GWSW".to_string(),
                    None => format!("GWSW {}", s.code()),
                };
                let mut name = base.clone();
                let mut k = 2;
                while names.contains(&name) {
                    name = format!("{base} {k}");
                    k += 1;
                }
                name
            }
        };
        names.push(name.clone());
        joined_to += earlier.len();
        if !earlier.is_empty() {
            labels.push(t!("aangesloten op {}", "joined to {}", earlier.iter().map(|&n| existing[n].net.naam.as_str()).collect::<Vec<_>>().join(" + ")));
        }
        let referentie = earlier.first().map_or(Referentie::Auto, |&n| existing[n].referentie);
        if let Some(other) = earlier.iter().map(|&n| &existing[n]).find(|g| g.referentie != referentie) {
            return Err(t!(
                "Riolen {} en {} gebruiken verschillende bronnen voor het maaiveld ({} en {}). Kies eerst dezelfde bron met CIV_SEWER_UPDATE RIOOL=<naam> REFERENTIE=AUTO|ONTWERP|AHN.",
                "Sewers {} and {} use different ground sources ({} and {}). Choose the same source first with CIV_SEWER_UPDATE RIOOL=<name> REFERENTIE=AUTO|ONTWERP|AHN.",
                name, other.net.naam, referentie.code(), other.referentie.code()
            ));
        }
        let mut joined_ground;
        let joined: Vec<&Gelezen> = earlier.iter().map(|&n| &existing[n]).collect();
        let ground = match (joined.first(), &mut new_ground) {
            (Some(_), _) => {
                joined_ground = Grond::for_joined(&ctx, &terrains, &joined)?;
                &mut joined_ground
            }
            (None, Some(ground)) => ground,
            (None, none) => none.insert(Grond::new(&ctx, &terrains, &Gelezen::new(Net::default(), referentie, Vec::new()))?),
        };
        net.naam = name;
        net.turn_downhill(&rising);
        let unknown_system = net.leidingen.iter().filter(|l| !l.stelsel.is_given()).count();
        let unknown_size = net.putten.iter().filter(|p| p.maat.is_none()).count();
        for &i in &given {
            net.leidingen[i].bestaand = true;
        }
        let mut warnings = ground.recalculate(&mut net, opt.step.max(0.5))?;
        warnings.extend(if earlier.is_empty() { ground.unread(&net.naam) } else { ground.unread_for(&net)? });
        if unknown_system > 0 {
            warnings.push(t!(
                "{}: van {} leiding(en) geeft de bron geen stelsel. Dat blijft zo tot u het opgeeft met CIV_SEWER_UPDATE LEIDING=<naam> STELSEL=DWA|HWA|GWA|ITR.",
                "{}: the source gives no system for {} pipe(s). That stays so until you give it with CIV_SEWER_UPDATE LEIDING=<name> STELSEL=DWA|HWA|GWA|ITR.",
                net.naam, unknown_system
            ));
        }
        let (turned, kept): (Vec<usize>, Vec<usize>) = rising.iter().filter(|i| !(net.leidingen[**i].turned && turned_before.contains(i))).partition(|i| net.leidingen[**i].turned);
        if !kept.is_empty() {
            let names: Vec<String> = kept.iter().map(|i| net.naam_leiding(*i)).collect();
            warnings.push(t!(
                "{}: loopt op van begin naar eind en houdt de richting van de bron, omdat het water van boven anders niet verder kan: {}. Is zo'n leiding in de bron andersom getekend, dan klopt het debiet niet",
                "{}: rises from start to end and keeps the direction of the source, because the water from above could not go on otherwise: {}. If the source drew such a pipe the wrong way round, the flow is wrong",
                net.naam, first_few(&names)
            ));
        }
        if !turned.is_empty() {
            let names: Vec<String> = turned.iter().map(|i| net.naam_leiding(*i)).collect();
            let no_system = if turned.iter().all(|i| net.leidingen[*i].stelsel.is_given()) { "" } else { tr(". Van niet elke leiding geeft de bron een stelsel; is het een persleiding, dan klopt de stroomrichting niet", ". The source does not give every one of them a system; if it is a pressure main, the flow direction is wrong") };
            warnings.push(t!(
                "{}: omgedraaid omdat het eind in de bron hoger ligt dan het begin, alsof het water omlaag loopt: {}{}",
                "{}: turned round because the end lies higher than the start in the source, as if the water runs down: {}{}",
                net.naam, first_few(&names), no_system
            ));
        }
        if unknown_size > 0 {
            warnings.push(t!(
                "{}: van {} put(ten) geeft de bron geen maat. Ze staan als cirkel van 1,0 m, maar tellen nergens als 1000 mm. Geef de maat op met CIV_SEWER_UPDATE PUTNR=<naam> PUT=<mm>.",
                "{}: the source gives no size for {} manhole(s). They are drawn as a 1.0 m circle but never count as 1000 mm. Give the size with CIV_SEWER_UPDATE PUTNR=<name> PUT=<mm>.",
                net.naam, unknown_size
            ));
        }
        warnings.extend(joined.iter().filter_map(|g| ground.other_ground(g)));
        sources.extend(ground.attribution());
        warnings.extend(net.bereken()?);
        for &i in &given {
            net.leidingen[i].bestaand = false;
        }
        let mut profile = Out::default();
        for n in earlier {
            let old = &existing[n];
            replaced.extend_from_slice(&old.handles);
            let Some(view) = views.remove(&old.net.naam) else { continue };
            replaced.extend(view.checks);
            if view.frames.is_empty() {
                continue;
            }
            let endpoint = |name: &str| {
                old.net.putten.iter().position(|p| p.naam == name)
                    .and_then(|k| at.get(&End::Old(n, k)).copied())
            };
            for frame in view.frames {
                let path = frame.path(&net, endpoint, &mut warnings)?;
                draw_profile(&ctx, &net, &path, ground, exaggeration.or(frame.exaggeration), Some(frame.at), frame.status, &mut profile)?;
                sources.extend(ground.attribution());
            }
            replaced.extend(view.profiles);
        }
        let design = net.putten.iter().filter(|p| !p.bestaand).count() + net.leidingen.iter().filter(|l| !l.bestaand).count();
        let mut g = Gelezen::new(net, referentie, auto);
        let state = if design > 0 { t!(", {} objecten ontwerp", ", {} objects design", design) } else { String::new() };
        let from = if labels.is_empty() { String::new() } else { format!(", {}", labels.join(" + ")) };
        msgs.push(format!("{} ({}{from}{}): {}{}", g.net.naam, s.label(), state, summary(&g.net), if warnings.is_empty() { String::new() } else { t!(" — let op: {}", " — note: {}", warnings.join("; ")) }));
        for (p, who) in g.net.putten.iter_mut().zip(puts) {
            p.identity = who;
        }
        let mut plan = Uit::default();
        draw_plan(&ctx_n, &g.net, &g, opt.point_labels, &mut plan)?;
        plan.mark(|tag| {
            let who = match tag {
                Tag::Leiding(i) => pipes.get(i),
                Tag::Put(_) | Tag::Overig => None,
            };
            who.cloned().flatten().map(|(id, source)| crate::identity::kept(id, source.as_deref()))
        });
        prepared.push((g.net.naam, plan.out, profile));
    }
    let originals = original_layers(&doc, used.into_iter().chain(old_labels).chain(replaced))?;
    let mut entities = Vec::new();
    let mut ranges = Vec::new();
    for (name, plan, profile) in prepared {
        let start = entities.len();
        entities.extend(plan.into_entities());
        let end = entities.len();
        entities.extend(profile.into_entities());
        ranges.push((name, start..end, end..entities.len()));
    }
    let label = tr("GWSW overnemen", "Take over GWSW");
    let handles_all = bridge::append_entities(label, None, entities, &originals)?;
    let mut plans = Vec::new();
    let mut profiles = Vec::new();
    for (name, plan, profile) in ranges {
        if !profile.is_empty() {
            profiles.push((name.clone(), handles_all[profile].to_vec()));
        }
        plans.push((name, handles_all[plan].to_vec()));
    }
    bridge::index_forget(&originals.iter().map(|(h, _)| *h).collect());
    bridge::index_set_many("riool", &plans);
    bridge::index_set_many("rioolprofiel", &profiles);
    let removed = originals.len();
    for source in sources {
        bridge::note_source(&source);
    }
    api::note("elementen", handles_all.len());
    api::note("vervangen", removed);
    api::note("zonder_bob", no_bob[0]);
    api::note("een_bob", one_bob[0]);
    api::note("ontwerp_zonder_bob", no_bob[1]);
    api::note("ontwerp_een_bob", one_bob[1]);
    api::note("afgeknipt", cut);
    api::note("aangesloten", joined_to);
    api::note("achtervoegsel", suffixed);
    api::note("met_bochten", with_bends);
    api::note("bochten_toegevoegd", bent_again);
    api::note("andere_lengte", other_length.clone());
    let mut notes = String::new();
    if with_bends > 0 {
        notes.push_str(&t!("; {} leiding(en) met bochten, die lopen zoals in de bron", "; {} pipe(s) with bends, which run as in the source", with_bends));
    }
    if bent_again > 0 {
        notes.push_str(&t!(
            "; {} leiding(en) die recht in de tekening stonden, kregen hun bochten uit de bron: lengte en verhang zijn veranderd, voer CIV_SEWER_CHECK opnieuw uit",
            "; {} pipe(s) that stood straight in the drawing got their bends from the source: length and slope changed, run CIV_SEWER_CHECK again",
            bent_again
        ));
    }
    notes.push_str(&stayed);
    if !other_length.is_empty() {
        notes.push_str(&t!(
            "; van {} leiding(en) geeft de bron een andere lengte dan haar lijn heeft, de lijn telt: {}",
            "; for {} pipe(s) the source states another length than its line has, the line counts: {}",
            other_length.len(), first_few(&other_length)
        ));
    }
    if suffixed > 0 {
        notes.push_str(&t!(
            "; {} put(ten) kregen een achtervoegsel (_2 …) omdat hun nummer in hetzelfde riool al bestond, de GWSW-export geeft ze hun eigen nummer",
            "; {} manhole(s) got a suffix (_2 …) because their number was in the same sewer already, the GWSW export gives them their own number",
            suffixed
        ));
    }
    if no_bob[0] > 0 {
        notes.push_str(&t!(
            "; van {} bestaande leiding(en) staat er geen BOB in de bron: die blijft onbekend, meet hem in",
            "; the source has no invert for {} existing pipe(s): it stays unknown, have it surveyed",
            no_bob[0]
        ));
    }
    if one_bob[0] > 0 {
        notes.push_str(&t!(
            "; van {} bestaande leiding(en) staat er maar één BOB in de bron: die nemen we over, de andere blijft onbekend",
            "; the source has only one invert for {} existing pipe(s): we take that one, the other stays unknown",
            one_bob[0]
        ));
    }
    if no_bob[1] + one_bob[1] > 0 {
        notes.push_str(&t!(
            "; {} leiding(en) in ontwerp zonder BOB of met maar één kregen de ontbrekende volgens de ontwerpregels",
            "; {} design pipe(s) without an invert or with only one got the missing one by the design rules",
            no_bob[1] + one_bob[1]
        ));
    }
    let skipped = if cut > 0 { format!(" {}", skipped()) } else { String::new() };
    Ok(t!(
        "GWSW overgenomen als bewerkbaar riool: {}. {} GWSW-elementen vervangen{}.{} Sluit een nieuw riool aan door CIV_SEWER in een van deze putten te laten eindigen.",
        "GWSW taken over as an editable sewer: {}. {} GWSW entities replaced{}.{} Join a new sewer by ending CIV_SEWER in one of these manholes.",
        msgs.join(" | ").trim_end_matches('.'),
        removed,
        notes,
        skipped
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(n: usize, step: f64, dn: f64, mat: Materiaal, g: impl Fn(f64) -> f64) -> Net {
        let putten: Vec<Put> = (0..n).map(|i| Put::new(format!("P{}", 101 + i), Metric::from_metres([i as f64 * step, 0.0]), Stelsel::Dwa, Some(standaard_put(dn)))).collect();
        let leidingen = (1..n).map(|i| Leiding::new(i - 1, i, dn, mat, Stelsel::Dwa)).collect();
        let mut net = Net { naam: "Riool 1".into(), putten, leidingen, ..Net::default() };
        let _ = net.sample_ground(&mut |p| Some(g(p[0])), 1.0);
        net
    }

    #[test]
    fn replacement_sewer_updates_the_shared_locked_layer_before_erasing_originals() {
        use crate::bridge::replacement_test_host::Drawing;
        use std::sync::Arc;

        for reject_batch in [true, false] {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), reject_batch));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 13630 + u64::from(reject_batch), unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                let mut net = run(2, 20.0, 250.0, Materiaal::Pvc, |_| 0.0);
                net.bereken().unwrap();
                let g = Gelezen::new(net, Referentie::Auto, vec![true]);
                let mut plan = Uit::default();
                draw_plan(&ctx, &g.net, &g, true, &mut plan).unwrap();
                let (old, pipe_layer) = {
                    let mut doc = drawing.doc.lock().unwrap();
                    let pipe_layer = plan.out.layers[0].0.name.clone();
                    assert!(pipe_layer.contains("DWA_RIOOLLEIDING_PVC_250"));
                    let mut old = Vec::new();
                    for (spec, entities) in plan.out.layers {
                        let mut layer = ocs_plugin_api::host::codec::tables::Layer::new(&spec.name);
                        layer.flags.locked = spec.name == pipe_layer;
                        doc.layers.add(layer).unwrap();
                        for e in entities {
                            old.push((doc.add_entity(e).unwrap(), spec.name.clone()));
                        }
                    }
                    (old, pipe_layer)
                };
                let result = write_net(&ctx, &g, true, Some(&old), "Riool bijwerken");
                let doc = drawing.doc.lock().unwrap();
                assert!(doc.layers.get(&pipe_layer).unwrap().is_locked());
                assert_eq!(doc.model_space_entities().count(), old.len());
                assert!(old.iter().all(|(h, _)| doc.get_entity(*h).is_some() == reject_batch));
                if reject_batch {
                    assert!(result.is_err());
                } else {
                    let (_, _, pipes) = result.unwrap();
                    assert_eq!(doc.get_entity(pipes[0].unwrap()).unwrap().common().layer, pipe_layer);
                }
            });
        }
    }

    #[test]
    fn replacement_sewer_update_includes_the_existing_profile_on_locked_layers() {
        check_sewer_profile_update(false);
    }

    #[test]
    fn replacement_sewer_keeps_the_plan_and_profile_if_the_profile_is_refused() {
        check_sewer_profile_update(true);
    }

    fn check_sewer_profile_update(reject_profile: bool) {
        use crate::bridge::replacement_test_host::Drawing;
        use std::sync::Arc;

        let mut drawing = Drawing::new(CadDocument::new(), false);
        drawing.reject_profile = reject_profile;
        let drawing = Arc::new(drawing);
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13640 + u64::from(reject_profile), unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            let mut opt = super::super::CivielOptions::default();
            opt.nlcs.status = nlcs::Status::B;
            let ctx = Ctx::new(&opt).unwrap();
            let mut net = run(2, 20.0, 250.0, Materiaal::Pvc, |_| 0.0);
            for put in &mut net.putten {
                put.maaiveld_vast = true;
            }
            net.bereken().unwrap();
            let g = Gelezen::new(net, Referentie::Auto, vec![true]);
            let mut plan = Uit::default();
            draw_plan(&ctx, &g.net, &g, true, &mut plan).unwrap();
            let mut profile = Out::default();
            let mut ground = Grond::new(&ctx, &Terrains::of(&CadDocument::new()), &g).unwrap();
            let at = [100.0, -100.0];
            draw_profile(&ctx, &g.net, &[0], &mut ground, None, Some(at), None, &mut profile).unwrap();
            let pipe_layer = plan.out.layers[0].0.name.clone();
            let old = {
                let mut doc = drawing.doc.lock().unwrap();
                let mut old = Vec::new();
                for (spec, entities) in plan.out.layers.into_iter().chain(profile.layers) {
                    if !doc.layers.contains(&spec.name) {
                        let mut layer = ocs_plugin_api::host::codec::tables::Layer::new(&spec.name);
                        layer.flags.locked = spec.name == pipe_layer;
                        doc.layers.add(layer).unwrap();
                    }
                    old.extend(entities.into_iter().map(|e| doc.add_entity(e).unwrap()));
                }
                old
            };
            let result = bijwerken(&opt, Some(g.net.naam.clone()), Wijziging::default(), None, &|_| {});
            let doc = drawing.doc.lock().unwrap();
            assert!(doc.layers.get(&pipe_layer).unwrap().is_locked());
            assert_eq!(result.is_err(), reject_profile, "{result:?}");
            assert!(old.iter().all(|h| doc.get_entity(*h).is_some() == reject_profile));
            assert_eq!(doc.model_space_entities().count(), old.len());
            let (profile_handles, place) = old_profile(&doc, &g.net.naam);
            assert!(!profile_handles.is_empty());
            assert_eq!(place.unwrap().at, at);
            let index = drawing.index.lock().unwrap();
            if reject_profile {
                assert!(index.is_empty());
            } else {
                assert_eq!(index.len(), 2);
            }
        });
    }

    #[test]
    fn an_update_keeps_the_saved_inverts_it_does_not_reach_and_names_those_it_moves() {
        use crate::bridge::replacement_test_host::Drawing;
        use std::sync::Arc;

        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13650, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            let opt = super::super::CivielOptions::default();
            let ctx = Ctx::new(&opt).unwrap();
            let mut net = run(4, 50.0, 315.0, Materiaal::Pvc, |_| 5.0);
            for put in &mut net.putten {
                put.maaiveld_vast = true;
            }
            let saved = [(3.692, 2.352), (2.352, 2.152), (2.152, 1.952)];
            for (l, (van, naar)) in net.leidingen.iter_mut().zip(saved) {
                (l.bob_van, l.bob_naar, l.verhang_min) = (Some(van), Some(naar), 0.004);
            }
            let g = Gelezen::new(net, Referentie::Auto, vec![false; 3]);
            let mut plan = Uit::default();
            draw_plan(&ctx, &g.net, &g, true, &mut plan).unwrap();
            for (spec, entities) in plan.out.layers {
                let mut doc = drawing.doc.lock().unwrap();
                doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(&spec.name)).unwrap();
                for e in entities {
                    doc.add_entity(e).unwrap();
                }
            }
            let update = |w: Wijziging| {
                let said = bijwerken(&opt, None, w, None, &|_| {}).unwrap();
                let net = lees(&drawing.doc.lock().unwrap(), &ctx).remove(0).net;
                (said, net.leidingen.iter().filter_map(Leiding::bobs).collect::<Vec<_>>())
            };
            let reports = |said: &str, pipe: &str, from: (f64, f64), to: (f64, f64)| {
                let change = |a, b| format!("{} → {}", nap(a, 4), nap(b, 4));
                said.lines().any(|s| s.starts_with(pipe) && s.contains(&change(from.0, to.0)) && s.contains(&change(from.1, to.1)))
            };
            let (said, levels) = update(Wijziging { leiding: Some("P103-P104".into()), materiaal: Some(Materiaal::Beton), ..Default::default() });
            assert_eq!(levels[..2], saved[..2], "{said}");
            assert!(levels[2].0 < saved[2].0 && reports(&said, "P103-P104 (LEIDING=3)", saved[2], levels[2]), "{said}");
            let (said, deeper) = update(Wijziging { leiding: Some("P101-P102".into()), dekking: Some(3.0), ..Default::default() });
            assert!(deeper.windows(2).all(|pipes| pipes[1].0 <= pipes[0].1 + 1e-4), "{deeper:?}");
            assert!(reports(&said, "P102-P103 (LEIDING=2)", saved[1], deeper[1]), "{said}");
            let (said, fixed) = update(Wijziging { put: Some("P103".into()), bob: Some(Some(-4.0)), ..Default::default() });
            assert!(fixed[2].0 == -4.0 && reports(&said, "P103-P104 (LEIDING=3)", deeper[2], fixed[2]), "{said}");
        });
    }

    #[test]
    fn new_work_leaves_an_existing_sewer_where_it_was_measured() {
        use crate::bridge::replacement_test_host::Drawing;
        use std::sync::Arc;

        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13651, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            let opt = super::super::CivielOptions::default();
            let ctx = Ctx::new(&opt).unwrap();
            let mut net = run(3, 50.0, 315.0, Materiaal::Pvc, |_| 5.0);
            for put in &mut net.putten {
                put.maaiveld_vast = true;
            }
            for put in &mut net.putten[..2] {
                put.bestaand = true;
            }
            net.leidingen[0].bestaand = true;
            (net.leidingen[0].bob_van, net.leidingen[0].bob_naar) = (Some(3.6), Some(3.41));
            net.bereken().unwrap();
            let g = Gelezen::new(net, Referentie::Auto, vec![true; 2]);
            let mut plan = Uit::default();
            draw_plan(&ctx, &g.net, &g, true, &mut plan).unwrap();
            for (spec, entities) in plan.out.layers {
                let mut doc = drawing.doc.lock().unwrap();
                doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(&spec.name)).unwrap();
                for mut e in entities {
                    if let EntityType::LwPolyline(line) = &mut e {
                        if super::super::data_value(&EntityType::LwPolyline(line.clone()), "leiding").as_deref() == Some("P102-P103") {
                            line.vertices[0].location.y += 3.0;
                        }
                    }
                    doc.add_entity(e).unwrap();
                }
            }
            let update = |w: Wijziging| {
                bijwerken(&opt, Some("Riool 1".into()), w, None, &|_| {}).unwrap();
                lees(&drawing.doc.lock().unwrap(), &ctx).remove(0).net
            };
            let joined = update(Wijziging::default());
            let junction = joined.putten.iter().find(|p| p.naam == "P102").unwrap().xy;
            assert!(junction.distance(Metric::from_metres([50.0, 0.0])) < 1e-6);
            let split = update(Wijziging { invoegen: Some([25.0, 0.0]), ..Default::default() });
            let mut existing: Vec<_> = split.leidingen.iter().filter(|l| l.bestaand).filter_map(Leiding::bobs).collect();
            existing.sort_by(|a, b| b.0.total_cmp(&a.0));
            assert_eq!(existing, [(3.6, 3.505), (3.505, 3.41)]);
        });
    }

    #[test]
    fn a_rising_pressure_main_keeps_the_direction_and_inverts_of_its_source() {
        use crate::bridge::replacement_test_host::Drawing;
        use std::sync::Arc;

        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13652, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            let opt = super::super::CivielOptions::default();
            let ctx = Ctx::new(&opt).unwrap();
            let pipes = [("A", "B", "GemengdRiool", 2.0, 1.8), ("B", "C", "Drukleiding", 1.0, 3.0), ("C", "D", "GemengdRiool", 2.9, 2.7), ("D", "E", "VrijvervalRioolleiding", 2.4, 2.6)];
            for (i, (from, to, kind, start, end)) in pipes.into_iter().enumerate() {
                let spec = ctx.layer("RI", &leiding_object(kind, Stelsel::from_gwsw(kind, ""), Materiaal::Beton, 300.0, None), Element::G).unwrap();
                let data = record(&[
                    ("naam", format!("{from}-{to}")), ("type", kind.into()), ("stelseltype", "Rioolstelsel".into()), ("stelsel", "Net".into()), ("ontwerp", "ja".into()),
                    ("beginpunt", from.into()), ("eindpunt", to.into()), ("bob_beginpunt_leiding", start.to_string()), ("bob_eindpunt_leiding", end.to_string()),
                ]);
                let mut doc = drawing.doc.lock().unwrap();
                if !doc.layers.contains(&spec.name) {
                    doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(&spec.name)).unwrap();
                }
                doc.add_entity(pline(vec![[i as f64 * 50.0, 0.0], [(i + 1) as f64 * 50.0, 0.0]], false, &spec, 1.0, Some(&data))).unwrap();
            }
            let drawn = || {
                let net = lees(&drawing.doc.lock().unwrap(), &ctx).remove(0).net;
                let mut pipes: Vec<(String, Option<(f64, f64)>)> = (0..net.leidingen.len()).map(|i| (net.naam_leiding(i), net.leidingen[i].bobs())).collect();
                pipes.sort_by(|a, b| a.0.cmp(&b.0));
                (pipes, net)
            };
            let said = van_gwsw(&opt, None, None, &|_| {}).unwrap();
            let (taken, net) = drawn();
            let as_given = [("A-B", (2.0, 1.8)), ("B-C", (1.0, 3.0)), ("C-D", (2.9, 2.7)), ("D-E", (2.4, 2.6))].map(|(name, inverts)| (name.to_string(), Some(inverts)));
            assert_eq!(taken, as_given, "{said}");
            let main = (0..4).find(|i| net.naam_leiding(*i) == "B-C").unwrap();
            assert!(net.verhang_told(main).starts_with("1:25 ") && said.contains("D-E"), "{said}");
            let said = bijwerken(&opt, None, Wijziging { leiding: Some("B-C".into()), dekking: Some(2.0), ..Default::default() }, None, &|_| {}).unwrap();
            assert_eq!(drawn().0, as_given, "{said}");
        });
    }

    #[test]
    fn a_pipe_joins_the_manhole_that_stays_when_it_names_the_copy_of_another_dataset() {
        use crate::bridge::replacement_test_host::Drawing;
        use crate::gis::vector::Feature;
        use std::sync::Arc;

        let feature = |dataset: &str, id: &str, kind: &str, given: &[(&str, serde_json::Value)]| {
            let mut f = Feature::default();
            for (k, v) in [("type", format!("http://data.gwsw.nl/1.5/totaal/{kind}")), ("dataset", format!("https://data.example.nl/{dataset}")), ("uri", format!("{dataset}-{id}")), ("naam", id.into())] {
                f.props.insert(k.into(), v.into());
            }
            f.props.extend(given.iter().map(|(k, v)| (k.to_string(), v.clone())));
            f
        };
        let manhole = |dataset: &str, name: &str, x: f64| Feature {
            points: vec![[x, 425_000.0]],
            ..feature(dataset, name, "Inspectieput", &[("maaiveldhoogte", 2.5.into()), ("breedte_put", 1000.into()), ("lengte_put", 1000.into())])
        };
        let pipe = |dataset: &str, [from, to]: [&str; 2], x: [f64; 2], levels: [f64; 2]| Feature {
            lines: vec![(x.map(|x| [x, 425_000.0]).to_vec(), false)],
            ..feature(dataset, &format!("{from}-{to}"), "GemengdRiool", &[
                ("beginpunt", from.into()), ("eindpunt", to.into()), ("uri_b", format!("{dataset}-{from}").into()), ("uri_e", format!("{dataset}-{to}").into()),
                ("bob_beginpunt_leiding", levels[0].into()), ("bob_eindpunt_leiding", levels[1].into()),
            ])
        };
        let here = [
            ("beheerput".to_string(), vec![manhole("Here", "A", 105_000.0), manhole("Here", "B", 105_020.0)]),
            ("beheerleiding".to_string(), vec![pipe("Here", ["A", "B"], [105_000.0, 105_020.0], [1.0, 0.9])]),
        ];
        let there = [
            ("beheerput".to_string(), vec![manhole("There", "B", 105_020.005), manhole("There", "C", 105_040.0)]),
            ("beheerleiding".to_string(), vec![pipe("There", ["B", "C"], [105_020.005, 105_040.0], [0.9, 0.8])]),
        ];
        let both: Vec<(String, Vec<Feature>)> = here.iter().zip(&there).map(|((collection, a), (_, b))| (collection.clone(), a.iter().chain(b).cloned().collect())).collect();
        for (tab_id, deliveries) in [(13_660, vec![both.clone()]), (13_661, vec![here.to_vec(), both.clone()]), (13_662, vec![here.to_vec(), there.to_vec(), both])] {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let site = crate::gis::site::Site { origin_e: 105_020.0, origin_n: 425_000.0, width: 100.0, height: 100.0, ..Default::default() };
                for delivery in &deliveries {
                    crate::riolering::place(&site, delivery, |_| Default::default()).unwrap();
                }
                let opt = super::super::CivielOptions::default();
                let said = van_gwsw(&opt, None, None, &|_| {}).unwrap();
                let nets = lees(&drawing.doc.lock().unwrap(), &Ctx::new(&opt).unwrap());
                assert_eq!(nets.len(), 1, "{said}");
                let mut manholes: Vec<(&str, Option<f64>, Option<[f64; 2]>)> = nets[0].net.putten.iter().map(|p| (p.naam.as_str(), p.maaiveld, p.maat)).collect();
                manholes.sort_by_key(|(name, ..)| *name);
                assert_eq!(manholes, ["A", "B", "C"].map(|name| (name, Some(2.5), Some([1000.0, 0.0]))), "{said}");
            });
        }
    }

    #[test]
    fn a_bent_pipe_runs_as_in_the_source_also_when_an_earlier_version_took_it_over_straight() {
        use crate::bridge::replacement_test_host::Drawing;
        use crate::gis::vector::Feature;
        use std::sync::Arc;

        let feature = |id: &str, kind: &str, given: &[(&str, serde_json::Value)]| {
            let mut f = Feature::default();
            for (k, v) in [("type", format!("http://data.gwsw.nl/1.5/totaal/{kind}")), ("dataset", "https://data.example.nl/Here".into()), ("uri", id.to_string()), ("naam", id.into())] {
                f.props.insert(k.into(), v.into());
            }
            f.props.extend(given.iter().map(|(k, v)| (k.to_string(), v.clone())));
            f
        };
        let manhole = |name: &str, at: XY| Feature { points: vec![at], ..feature(name, "Inspectieput", &[("maaiveldhoogte", 2.5.into())]) };
        let line = [[105_000.0, 425_000.0], [105_010.0, 425_012.0], [105_030.0, 425_009.0], [105_040.0, 425_000.0]];
        let pipe = Feature {
            lines: vec![(line.to_vec(), false)],
            ..feature("A-B", "GemengdRiool", &[
                ("beginpunt", "A".into()), ("eindpunt", "B".into()), ("uri_b", "A".into()), ("uri_e", "B".into()),
                ("bob_beginpunt_leiding", 0.8.into()), ("bob_eindpunt_leiding", 1.8.into()),
            ])
        };
        let source = [("beheerput".to_string(), vec![manhole("A", line[0]), manhole("B", line[3])]), ("beheerleiding".to_string(), vec![pipe])];
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13_663, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            let site = crate::gis::site::Site { origin_e: 105_020.0, origin_n: 425_000.0, width: 100.0, height: 100.0, ..Default::default() };
            let opt = super::super::CivielOptions::default();
            let taken_over = || {
                crate::riolering::place(&site, &source, |_| Default::default()).unwrap();
                let said = van_gwsw(&opt, None, None, &|_| {}).unwrap();
                let doc = drawing.doc.lock().unwrap();
                let pipes: Vec<(Handle, Vec<XY>, f64)> = doc.model_space_entities()
                    .filter(|e| matches!(e, EntityType::LwPolyline(_)) && (e.common().layer.contains("LEIDING") || data_value(e, "rol").as_deref() == Some("leiding")))
                    .map(|e| (e.common().handle, vertices(e).into_iter().map(|(at, _)| at).collect(), num(e, "lengte").unwrap())).collect();
                assert_eq!(pipes.len(), 1, "{said}");
                let (handle, points, length) = pipes.into_iter().next().unwrap();
                let downhill: Vec<XY> = line.iter().rev().map(|p| [p[0] - 105_020.0, p[1] - 425_000.0]).collect();
                let placed = if points[0][0] > 1_000.0 { line.iter().rev().copied().collect() } else { downhill };
                assert!(points.len() == 4 && points.iter().zip(&placed).all(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-3), "{points:?} {said}");
                assert!((length - (244_f64.sqrt() + 409_f64.sqrt() + 181_f64.sqrt())).abs() < 1e-3, "{length}");
                handle
            };
            let handle = taken_over();
            if let Some(EntityType::LwPolyline(pipe)) = drawing.doc.lock().unwrap().get_entity_mut(handle) {
                pipe.vertices.drain(1..3);
            }
            taken_over();
        });
    }

    #[test]
    fn a_pipe_that_rises_is_turned_unless_that_cuts_the_route() {
        use Stelsel::{Druk, Dwa, Gwa, Hwa};
        type Pipe = (usize, usize, Stelsel, f64);
        let nets: [(&str, &[Pipe], &[usize]); 11] = [
            ("a settled pipe halfway", &[(0, 1, Gwa, -0.4), (1, 2, Gwa, 0.03), (2, 3, Gwa, -0.4)], &[]),
            ("two settled pipes in a row", &[(0, 1, Gwa, -0.4), (1, 2, Gwa, 0.03), (2, 3, Gwa, 0.03), (3, 4, Gwa, -0.4)], &[]),
            ("a settled pipe before a pressure main", &[(0, 1, Dwa, -0.4), (1, 2, Dwa, 0.03), (2, 3, Druk, -0.4)], &[]),
            ("a settled last pipe", &[(0, 1, Gwa, -0.4), (1, 2, Gwa, 0.03)], &[]),
            ("a settled foul pipe beside a storm sewer", &[(0, 1, Dwa, -0.4), (1, 2, Dwa, 0.03), (2, 3, Dwa, -0.4), (1, 4, Hwa, -0.4)], &[]),
            ("a sewer drawn from its outlet upwards", &[(0, 1, Gwa, 0.03), (1, 2, Gwa, 0.03), (0, 3, Gwa, 0.03)], &[0, 1, 2]),
            ("a branched sewer drawn from its outlet upwards, one branch rising above its own top", &[(0, 1, Gwa, 0.2), (1, 2, Gwa, 0.2), (1, 3, Gwa, 0.35)], &[0, 1, 2]),
            ("a sewer drawn from its outlet upwards that a sewer from elsewhere flows into", &[(0, 1, Gwa, 0.03), (1, 2, Gwa, 0.03), (3, 1, Gwa, -0.4)], &[0, 1]),
            ("one pipe drawn against the others", &[(0, 1, Gwa, -0.4), (2, 1, Gwa, 0.03), (2, 3, Gwa, -0.4)], &[1]),
            ("a pipe between two sewers that rises above its own top", &[(0, 1, Gwa, -0.4), (1, 2, Gwa, 1.5), (2, 3, Gwa, -0.4)], &[1]),
            ("a pipe drawn away from a manhole with a way out", &[(0, 1, Gwa, -0.4), (1, 2, Gwa, -0.4), (1, 3, Gwa, 0.03)], &[2]),
        ];
        for (what, pipes, expected) in nets {
            let putten = (0..5).map(|k| Put::new(format!("K{k}"), Metric::from_metres([50.0 * k as f64, 0.0]), Gwa, None)).collect();
            let leidingen = pipes.iter().map(|(van, naar, system, rise)| Leiding { bob_van: Some(0.0), bob_naar: Some(*rise), ..Leiding::new(*van, *naar, 300.0, Materiaal::Beton, *system) }).collect();
            let mut net = Net { putten, leidingen, ..Net::default() };
            net.turn_downhill(&(0..pipes.len()).filter(|i| net.leidingen[*i].rises()).collect());
            let turned: Vec<usize> = (0..pipes.len()).filter(|i| net.leidingen[*i].turned).collect();
            assert_eq!(turned, expected, "{what}");
        }
    }

    #[test]
    fn flat_ground_gives_minimum_cover_and_slope() {
        let mut net = run(4, 50.0, 250.0, Materiaal::Pvc, |_| 0.0);
        assert!(net.bereken().unwrap().is_empty());
        let first = -0.8 - (0.2354 + 0.0073);
        assert!((net.leidingen[0].bob_van.unwrap() - first).abs() < 1e-9, "{:?}", net.leidingen[0].bob_van);
        for i in 0..3 {
            assert!((net.verhang(i).unwrap() - 1.0 / 250.0).abs() < 1e-12);
            assert!((net.leidingen[i].bob_van.unwrap() - (first - 0.2 * i as f64)).abs() < 1e-9);
        }
        let c = net.dekking(0);
        assert!((c[0].1 - 0.8).abs() < 1e-9 && c.last().unwrap().1 > 0.99);
        assert_eq!(net.bob_laagst(3), net.leidingen[2].bob_naar);
    }

    #[test]
    fn a_fixed_invert_neither_makes_the_pipe_dive_nor_run_uphill() {
        let ends = |fixed: Option<f64>| {
            let mut net = run(2, 60.0, 250.0, Materiaal::Pvc, |_| 0.0);
            net.putten[0].bob_vast = fixed;
            net.bereken().unwrap();
            net.leidingen[0].bobs().unwrap()
        };
        let (start, end) = ends(None);
        assert!((ends(Some(start + 1.0)).1 - end).abs() < 1e-9);
        assert!((ends(Some(start - 0.5)).1 - (end - 0.5)).abs() < 1e-9);
    }

    #[test]
    fn the_pipe_follows_ground_that_falls_faster_than_the_minimum_slope() {
        let mut net = run(3, 40.0, 315.0, Materiaal::Pvc, |x| 2.0 - x / 50.0);
        net.bereken().unwrap();
        assert!((net.verhang(0).unwrap() - 0.02).abs() < 1e-9 && (net.verhang(1).unwrap() - 0.02).abs() < 1e-9);
        for i in 0..2 {
            for (_, c) in net.dekking(i) {
                assert!((c - 0.8).abs() < 1e-6, "{c}");
            }
        }
        let mut net = run(2, 40.0, 315.0, Materiaal::Pvc, |x| 2.0 - x / 50.0 - if x == 39.0 { 0.04 } else { 0.0 });
        net.bereken().unwrap();
        assert!((net.dekking(0)[0].1 - 0.8).abs() < 1e-6 && (net.verhang(0).unwrap() - 0.82 / 39.0).abs() < 1e-6);
        for dip in [2.0, 20.0] {
            let mut net = run(2, 40.0, 315.0, Materiaal::Pvc, |x| if (x - dip).abs() < 1.0 { -1.0 } else { 0.0 });
            net.bereken().unwrap();
            let min = net.dekking(0).iter().map(|c| c.1).fold(f64::MAX, f64::min);
            assert!((min - 0.8).abs() < 1e-6, "{min}");
            assert!((net.verhang(0).unwrap() - min_verhang(315.0)).abs() < 1e-9, "a dip {dip} m past the manhole: {:?}", net.verhang(0));
        }
    }

    #[test]
    fn a_larger_pipe_matches_crowns_and_a_fixed_bob_is_kept() {
        let mut net = run(3, 50.0, 250.0, Materiaal::Pvc, |_| 0.0);
        net.leidingen[1].dn = 400.0;
        net.leidingen[1].verhang_min = min_verhang(400.0);
        net.bereken().unwrap();
        let drop = (Materiaal::Pvc.binnen(400.0) - Materiaal::Pvc.binnen(250.0)) / 1000.0;
        let by_cover = -0.8 - (Materiaal::Pvc.binnen(400.0) + Materiaal::Pvc.wand(400.0)) / 1000.0;
        let expect = (net.leidingen[0].bob_naar.unwrap() - drop).min(by_cover);
        assert!((net.leidingen[1].bob_van.unwrap() - expect).abs() < 1e-9);
        let mut net = run(2, 50.0, 250.0, Materiaal::Pvc, |_| 0.0);
        net.putten[0].bob_vast = Some(-1.5);
        assert!(net.bereken().unwrap().is_empty());
        assert_eq!(net.leidingen[0].bob_van, Some(-1.5));
        net.putten[0].bob_vast = Some(-0.5);
        let w = net.bereken().unwrap();
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(net.leidingen[0].bob_van, Some(-0.5));
    }

    #[test]
    fn a_branch_joins_and_an_existing_pipe_stays() {
        let mut net = run(3, 50.0, 315.0, Materiaal::Pvc, |_| 0.0);
        for l in &mut net.leidingen {
            l.bestaand = true;
        }
        net.leidingen[0].bob_van = Some(-1.2);
        net.leidingen[0].bob_naar = Some(-1.3);
        net.leidingen[1].bob_van = Some(-1.3);
        net.leidingen[1].bob_naar = Some(-1.4);
        net.putten.push(Put::new("P4".into(), Metric::from_metres([50.0, 60.0]), Stelsel::Dwa, Some([800.0, 0.0])));
        net.leidingen.push(Leiding::new(3, 1, 250.0, Materiaal::Pvc, Stelsel::Dwa));
        let _ = net.sample_ground(&mut |_| Some(0.0), 1.0);
        let w = net.bereken().unwrap();
        assert_eq!(net.volgorde().unwrap(), vec![2]);
        assert_eq!((net.leidingen[0].bob_van, net.leidingen[1].bob_naar), (Some(-1.2), Some(-1.4)));
        assert!(w.is_empty(), "{w:?}");
        net.leidingen[2].dekking_min = 1.2;
        let w = net.bereken().unwrap();
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(net.pad(None, None).unwrap(), vec![2, 1]);
        assert_eq!(net.pad(Some(0), None).unwrap(), vec![0, 1]);
        assert!(net.pad(Some(2), Some(0)).is_err());
        assert_eq!(net.aandeel().of_pipe, [50.0 / 160.0, 1.0, 60.0 / 160.0]);
    }

    #[test]
    fn a_loop_is_refused() {
        let mut net = run(3, 50.0, 250.0, Materiaal::Pvc, |_| 0.0);
        net.leidingen.push(Leiding::new(2, 0, 250.0, Materiaal::Pvc, Stelsel::Dwa));
        assert!(net.volgorde().is_err());
    }

    #[test]
    fn prandtl_colebrook_full_pipe() {
        let v = snelheid_vol(0.3, 0.004, 0.001);
        assert!((v - 0.9247).abs() < 0.001, "{v}");
        for (width, shape, height, litres) in [(300.0, "Rond", 300.0, 65.4), (300.0, "http://data.gwsw.nl/1.5/totaal/rond_met_materiaal", 300.0, 65.4), (2000.0, "Rechthoekig", 1000.0, 2937.0), (1000.0, "Rechthoekig", 2000.0, 2937.0), (300.0, "Eivormig", 450.0, 63.2), (300.0, "EivormigOmgekeerd", 450.0, 63.2)] {
            let pipe = Leiding { vorm: Vorm::unless_round(shape, width, Some(height)), ..Leiding::new(0, 1, width, Materiaal::Beton, Stelsel::Gwa) };
            let (slope, k) = if width == height { (0.004, 0.001) } else { (0.002, 0.003) };
            let (_, capacity) = pipe.full_flow(slope, k).unwrap();
            assert!((capacity / litres - 1.0).abs() < 0.002, "{shape} {width}×{height}: {capacity}");
        }
        for (shape, height) in [("Muil", 600.0), ("Eivormig", 400.0), ("", 600.0), ("rond_met_materiaal", 600.0)] {
            assert!(Leiding { vorm: Vorm::unless_round(shape, 800.0, Some(height)), ..Leiding::new(0, 1, 800.0, Materiaal::Beton, Stelsel::Gwa) }.full_flow(0.002, 0.003).is_none());
        }
        assert!(snelheid_vol(0.3, 0.004, 0.0004) > v && snelheid_vol(0.3, 0.008, 0.001) > v);
        assert_eq!(snelheid_vol(0.3, 0.0, 0.001), 0.0);
    }

    #[test]
    fn design_values_and_arguments() {
        assert_eq!(parse_verhang("1:250").unwrap(), 0.004);
        assert!((parse_verhang("4").unwrap() - 0.004).abs() < 1e-15);
        assert_eq!(parse_verhang("0,004").unwrap(), 0.004);
        assert!(parse_verhang("x").is_err() && parse_verhang("-1").is_err());
        assert_eq!(verhang_text(0.004), "1:250");
        assert_eq!(verhang_text(1.0 / 317.0), "1:315");
        assert_eq!(parse_maat("800x1000").unwrap(), [800.0, 1000.0]);
        assert_eq!(parse_maat("1000").unwrap(), [1000.0, 0.0]);
        assert!(parse_maat("50").is_err());
        assert_eq!(parse_oppervlak("1,25ha").unwrap(), 12_500.0);
        assert_eq!(parse_oppervlak("800").unwrap(), 800.0);
        assert_eq!(putnummers("P101", 3), vec!["P101", "P102", "P103"]);
        assert_eq!(putnummers("DWA-008", 3), vec!["DWA-008", "DWA-009", "DWA-010"]);
        assert_eq!(Materiaal::Pvc.wand(315.0), 9.2);
        assert!((Materiaal::Pvc.binnen(250.0) - 235.4).abs() < 1e-9);
        assert_eq!(Materiaal::Beton.wand(300.0), 55.0);
        assert_eq!(Materiaal::Beton.wand(550.0), 78.0);
        assert_eq!(Materiaal::Beton.binnen(300.0), 300.0);
        assert_eq!(Materiaal::Beton.buiten(300.0), 410.0);
        assert_eq!(min_verhang(250.0), 1.0 / 250.0);
        assert_eq!(standaard_put(250.0), [800.0, 0.0]);
        assert_eq!(standaard_put(500.0), [1000.0, 0.0]);
        assert_eq!(standaard_put(3000.0), [2000.0, 0.0]);
        assert_eq!(max_putafstand(315.0), 70.0);
        assert_eq!(Stelsel::parse("hemelwater"), Some(Stelsel::Hwa));
        assert_eq!(Stelsel::from_gwsw("Vuilwaterriool", ""), Stelsel::Dwa);
        assert_eq!(Materiaal::parse("Polypropyleen"), Some(Materiaal::Pp));
        let t = Toets { oppervlak: Some(10_000.0), inwoners: Some(300.0), ..Default::default() };
        assert!((t.debiet().unwrap().0 - (60.0 + 1.0)).abs() < 1e-9);
    }

    #[test]
    fn layers_follow_the_gwsw_import() {
        assert_eq!(leiding_object("Vuilwaterriool", Stelsel::Dwa, Materiaal::Pvc, 250.0, None), "DWA_RIOOLLEIDING_PVC_250");
        assert_eq!(leiding_object("Hemelwaterriool", Stelsel::Hwa, Materiaal::Beton, 600.0, None), "HWA_RIOOLLEIDING_BETON_600");
        assert_eq!(put_object(Stelsel::Dwa), "DWA_RIOOLPUT_INSPECTIEPUT");
        for s in Stelsel::ALL {
            for what in ["PUTNUMMER", "PUTDEKSELNIVEAU", "BOB", "STROMINGSRICHTING"] {
                assert!(nlcs::object_by_name("RI", &label_object(s, what)).is_some(), "{} {what}", s.code());
            }
            assert!(nlcs::object_by_name("RI", &put_object(s)).is_some());
        }
    }

    #[test]
    fn what_the_source_leaves_out_stays_left_out() {
        let mut net = run(5, 45.0, 250.0, Materiaal::Pvc, |_| 1.0);
        net.bereken().unwrap();
        let home = "http://example.org/x#net";
        for (l, kind) in net.leidingen.iter_mut().zip(["Rioolleiding", "Duiker", "GemengdRiool", "Leidingsegment"]) {
            l.stelsel = Stelsel::from_gwsw(kind, "Rioolstelsel");
            l.keep_source_kind(kind);
            l.stelsel_iri = Some(home.into());
        }
        for p in &mut net.putten {
            (p.stelsel, p.maat, p.stelsel_iri) = (Stelsel::NietOpgegeven, None, Some(home.into()));
        }
        let layers: Vec<String> = net.leidingen.iter().map(Leiding::nlcs_object).collect();
        assert_eq!(layers, ["OVERIG_RIOOLLEIDING_PVC", "OVERIG_DUIKER", "GWA_RIOOLLEIDING_PVC_250", "PERSLEIDING"]);
        let subjects = |n: usize| (0..n).map(|_| gwsw::Subject::of(uuid::Uuid::new_v4(), None)).collect();
        let subjects = Subjects { putten: vec![subjects(5)], leidingen: vec![subjects(4)], ns: uuid::Uuid::nil() };
        let written = |net: &Net| gwsw::read_orox(&gwsw::write_orox(&orox_of(&[net], &subjects, &|p| Ok(p.metres())).unwrap())).unwrap();
        let said = |f: &Feature, k: &str| f.props.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let system = |f: &Feature| Stelsel::from_gwsw(&said(f, "type"), &said(f, "stelseltype"));
        let pipes_in = |features: &[Feature]| {
            let mut read: Vec<(String, Stelsel)> = features.iter().map(|f| (gwsw::term(f.props.get("type")), system(f))).collect();
            read.sort();
            read
        };
        let data = written(&net);
        assert_eq!(pipes_in(&data[0].1), [("Duiker".into(), Stelsel::NietOpgegeven), ("GemengdRiool".into(), Stelsel::Gwa), ("Leidingsegment".into(), Stelsel::Druk), ("Rioolleiding".into(), Stelsel::NietOpgegeven)]);
        assert!(data[1].1.iter().all(|f| f.props.get("breedte_put").is_none_or(|v| v.is_null())));
        let (puts, pipes) = csv_of(&[&net], "RD", &|p| Ok(p.metres())).unwrap();
        assert!(puts.lines().skip(1).all(|l| l.contains(gwsw::told(gwsw::SIZE_NOT_GIVEN)) && !l.contains("1000")), "{puts}");
        assert_eq!(pipes.matches(gwsw::told(gwsw::SYSTEM_NOT_GIVEN)).count(), 2, "{pipes}");
        net.leidingen[1].give_system(Stelsel::Hwa);
        assert_eq!(pipes_in(&written(&net)[0].1), [("Duiker".into(), Stelsel::Hwa), ("GemengdRiool".into(), Stelsel::Gwa), ("Leidingsegment".into(), Stelsel::Druk), ("Rioolleiding".into(), Stelsel::NietOpgegeven)]);
        net.putten[3].stelsel = Stelsel::Hwa;
        let manholes: BTreeMap<String, Stelsel> = written(&net)[1].1.iter().map(|f| (said(f, "naam"), system(f))).collect();
        assert_eq!(manholes, net.putten.iter().map(|p| (p.naam.clone(), p.stelsel)).collect::<BTreeMap<_, _>>());
        net.leidingen[0].give_system(Stelsel::Dwa);
        assert_eq!(pipes_in(&written(&net)[0].1), [("Duiker".into(), Stelsel::Hwa), ("GemengdRiool".into(), Stelsel::Gwa), ("Leidingsegment".into(), Stelsel::Druk), ("Vuilwaterriool".into(), Stelsel::Dwa)]);
    }

    #[test]
    fn the_design_flow_is_shared_out_over_the_pipes_that_collect_it() {
        use Stelsel::{Druk, Dwa, Gwa, Hwa, NietOpgegeven, Vacuum};
        type Pipe = (usize, usize, Stelsel, Option<f64>);
        let nets: [(&str, &[[f64; 2]], &[Pipe], &[usize]); 14] = [
            ("two systems in opposite directions between the same manholes", &[[0.0, 0.0], [300.0, 0.0], [350.0, 0.0]], &[(0, 1, Dwa, Some(300.0 / 350.0)), (1, 2, Dwa, Some(1.0)), (2, 1, Hwa, Some(1.0))], &[]),
            ("a pressure main between combined pipes", &[[0.0, 0.0], [100.0, 0.0], [2100.0, 0.0], [2200.0, 0.0]], &[(0, 1, Gwa, Some(0.5)), (1, 2, Druk, None), (2, 3, Gwa, Some(1.0))], &[]),
            ("a vacuum main between combined pipes", &[[0.0, 0.0], [100.0, 0.0], [2100.0, 0.0], [2200.0, 0.0]], &[(0, 1, Gwa, Some(0.5)), (1, 2, Vacuum, None), (2, 3, Gwa, Some(1.0))], &[]),
            ("a pressure main that joins from the side", &[[0.0, 0.0], [100.0, 0.0], [2100.0, 0.0], [200.0, 0.0]], &[(0, 1, Gwa, Some(0.5)), (2, 1, Druk, None), (1, 3, Gwa, Some(1.0))], &[]),
            ("a pump pit with an overflow", &[[0.0, 0.0], [60.0, 0.0], [460.0, 0.0], [510.0, 0.0], [60.0, 20.0]], &[(0, 1, Gwa, Some(60.0 / 130.0)), (1, 2, Druk, None), (2, 3, Gwa, Some(110.0 / 130.0)), (1, 4, Gwa, Some(80.0 / 130.0))], &[1]),
            ("a pump pit with an overflow, pumped on twice", &[[0.0, 0.0], [60.0, 0.0], [460.0, 0.0], [860.0, 0.0], [910.0, 0.0], [460.0, 20.0]], &[(0, 1, Gwa, Some(60.0 / 130.0)), (1, 2, Druk, None), (2, 3, Vacuum, None), (3, 4, Gwa, Some(110.0 / 130.0)), (2, 5, Gwa, Some(80.0 / 130.0))], &[2]),
            ("a storm sewer through the pump pit of a foul one", &[[0.0, 0.0], [100.0, 0.0], [500.0, 0.0], [600.0, 0.0], [100.0, 100.0], [100.0, 1100.0]], &[(0, 1, Dwa, Some(0.5)), (4, 1, Hwa, Some(100.0 / 1200.0)), (1, 2, Druk, None), (2, 3, Dwa, Some(1.0)), (1, 5, Hwa, Some(1.0))], &[]),
            ("a pressure main that pumps back", &[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0]], &[(0, 1, Gwa, Some(0.5)), (1, 2, Gwa, Some(1.0)), (2, 1, Druk, None)], &[]),
            ("a pipe without a system between combined pipes", &[[0.0, 0.0], [50.0, 0.0], [100.0, 0.0], [150.0, 0.0]], &[(0, 1, Gwa, Some(1.0 / 3.0)), (1, 2, NietOpgegeven, None), (2, 3, Gwa, Some(1.0))], &[]),
            ("a pipe that feeds two", &[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0], [100.0, 100.0]], &[(0, 1, Gwa, Some(1.0 / 3.0)), (1, 2, Gwa, Some(2.0 / 3.0)), (1, 3, Gwa, Some(2.0 / 3.0))], &[1]),
            ("two pressure mains side by side", &[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0], [300.0, 0.0]], &[(0, 1, Gwa, Some(0.5)), (1, 2, Druk, None), (1, 2, Druk, None), (2, 3, Gwa, Some(1.0))], &[]),
            (
                "branches that come together again beside a sewer with its own outlet",
                &[[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [200.0, 0.0], [200.0, 100.0], [300.0, 100.0], [0.0, 500.0], [600.0, 500.0]],
                &[(0, 1, Gwa, Some(1.0 / 12.0)), (1, 2, Gwa, Some(2.0 / 12.0)), (1, 3, Gwa, Some(2.0 / 12.0)), (2, 4, Gwa, Some(3.0 / 12.0)), (3, 4, Gwa, Some(3.0 / 12.0)), (4, 5, Gwa, Some(0.5)), (6, 7, Gwa, Some(0.5))],
                &[1],
            ),
            (
                "a ring of one system",
                &[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0], [200.0, 100.0], [100.0, 100.0], [300.0, 0.0]],
                &[(0, 1, Gwa, Some(1.0 / 6.0)), (1, 2, Gwa, Some(5.0 / 6.0)), (2, 3, Gwa, Some(5.0 / 6.0)), (3, 4, Gwa, Some(5.0 / 6.0)), (4, 1, Gwa, Some(5.0 / 6.0)), (2, 5, Gwa, Some(1.0))],
                &[2],
            ),
            ("a ring without a way out", &[[0.0, 0.0], [100.0, 0.0]], &[(0, 1, Gwa, Some(1.0)), (1, 0, Gwa, Some(1.0))], &[]),
        ];
        for (what, places, pipes, splits) in nets {
            let putten: Vec<Put> = places.iter().map(|xy| Put::new(format!("{xy:?}"), Metric::from_metres(*xy), Gwa, None)).collect();
            for turn in 0..2 * pipes.len() {
                let mut pipes = pipes.to_vec();
                pipes.rotate_left(turn / 2);
                if turn % 2 == 1 {
                    pipes.reverse();
                }
                let leidingen = pipes.iter().map(|(van, naar, system, _)| Leiding::new(*van, *naar, 300.0, Materiaal::Beton, *system)).collect();
                let share = Net { putten: putten.clone(), leidingen, ..Net::default() }.aandeel();
                for (share, (van, naar, _, expected)) in share.of_pipe.iter().zip(&pipes) {
                    assert!(expected.is_none_or(|e| (share - e).abs() < 1e-9), "{what}, pipe {van}-{naar}: {share}, not {expected:?}");
                }
                assert!(share.splits_at.iter().eq(splits), "{what}: {:?}", share.splits_at);
            }
        }
    }

    #[test]
    fn a_designed_run_reads_back_from_gwsw_orox() {
        let mut net = run(3, 45.0, 250.0, Materiaal::Pvc, |_| 1.0);
        net.bereken().unwrap();
        let subjects = |n: usize| (0..n).map(|_| gwsw::Subject::of(uuid::Uuid::new_v4(), None)).collect();
        let subjects = Subjects { putten: vec![subjects(net.putten.len())], leidingen: vec![subjects(net.leidingen.len())], ns: uuid::Uuid::nil() };
        let o = orox_of(&[&net], &subjects, &|p| Ok([p[0] + 104_000.0, p[1] + 425_000.0])).unwrap();
        let ttl = gwsw::write_orox(&o);
        let data = gwsw::read_orox(&ttl).unwrap();
        let pipes = &data[0].1;
        assert_eq!(pipes.len(), 2);
        let p = pipes.iter().find(|f| f.props["naam"] == "P101-P102").unwrap();
        assert!((p.props["bob_beginpunt_leiding"].as_f64().unwrap() - net.leidingen[0].bob_van.unwrap()).abs() < 1e-3);
        assert!((p.props["bob_eindpunt_leiding"].as_f64().unwrap() - net.leidingen[0].bob_naar.unwrap()).abs() < 1e-3);
        assert_eq!(gwsw::nlcs_object("beheerleiding", p).unwrap().name, "DWA_RIOOLLEIDING_PVC_250");
        assert_eq!(data[1].1.len(), 3);
        let (puts, pipes) = csv_of(&[&net], "RD", &|p| Ok(p.metres())).unwrap();
        assert_eq!(puts.lines().count(), 4);
        assert_eq!(pipes.lines().count(), 3);
        assert!(pipes.contains(tr("P101-P102;P101;P102;DWA;PVC;250;235,4;7,3;45,000", "P101-P102;P101;P102;DWA;PVC;250;235.4;7.3;45.000")), "{pipes}");
    }
}
