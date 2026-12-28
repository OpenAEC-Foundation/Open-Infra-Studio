use std::collections::BTreeMap;
use std::sync::OnceLock;

use ocs_plugin_api::host::ExtendedDataRecord;
use serde_json::{json, Value};

use crate::gis::bag3d::{self, Building, Clearance, Kind, Lod, Model, Underpass};
use crate::lang::{tr, tr_format};
pub use crate::object_data::BUILDING_APP;

const ROOM_FOR_A_VALUE: usize = 220;
const FLAT_BELOW_DEGREES: f64 = 4.0;

const LABELS: [(&str, &str, &str); 32] = [
    ("vrije_hoogte_m", "Vrije hoogte (m)", "Clearance (m)"),
    ("vrije_hoogte_uit", "Vrije hoogte is", "Clearance is"),
    ("doorgang", "Doorgang (proef)", "Passage (trial)"),
    ("model", "Model", "Model"),
    ("kwaliteit", "Betrouwbaarheid", "Reliability"),
    ("gemeten", "Gemeten in", "Measured in"),
    ("veranderd", "Later veranderd", "Changed since"),
    ("bouwjaar", "Bouwjaar", "Built in"),
    ("status", "Status", "Status"),
    ("positie", "Plaats in de rij", "Place in the row"),
    ("woningen", "Woningen", "Homes"),
    ("bouwlagen", "Lagen (geschat)", "Floors (estimate)"),
    ("gebouwhoogte_m", "Hoogte (m)", "Height (m)"),
    ("hoogte_m", "Dakhoogte (m)", "Roof height (m)"),
    ("maaiveld_m", "Maaiveld (m NAP)", "Ground (m NAP)"),
    ("dak_min_m", "Laagste dak (m NAP)", "Lowest roof (m NAP)"),
    ("dak_50p_m", "Midden dak (m NAP)", "Middle roof (m NAP)"),
    ("dak_70p_m", "Dakpeil (m NAP)", "Roof level (m NAP)"),
    ("nok_m", "Nok (m NAP)", "Ridge (m NAP)"),
    ("dak_max_m", "Hoogste dak (m NAP)", "Highest roof (m NAP)"),
    ("inhoud_m3", "Inhoud (m³)", "Volume (m³)"),
    ("grond_m2", "Grondvlak (m²)", "Ground area (m²)"),
    ("buitenmuur_m2", "Buitenmuur (m²)", "Outer wall (m²)"),
    ("scheidingsmuur_m2", "Buurmuur (m²)", "Party wall (m²)"),
    ("daktype", "Daktype (bron)", "Roof type"),
    ("dak_plat_m2", "Plat dak (m²)", "Flat roof (m²)"),
    ("dak_schuin_m2", "Schuin dak (m²)", "Sloped roof (m²)"),
    ("dakrichting", "Dak per richting", "Roof by direction"),
    ("glasdak", "Glazen dak", "Glass roof"),
    ("kas", "Kas of grote hal", "Greenhouse, hall"),
    ("onderdoorgang", "Onderdoorgang", "Underpass"),
    ("uitgave", "3DBAG-uitgave", "3DBAG edition"),
];

const OF_AN_UNDERPASS: [&str; 3] = ["vrije_hoogte_m", "vrije_hoogte_uit", "doorgang"];

pub(crate) fn is_of_an_underpass(key: &str) -> bool {
    OF_AN_UNDERPASS.contains(&key)
}

pub(crate) fn once_left_out_a_no(key: &str) -> bool {
    ["veranderd", "glasdak", "kas", "onderdoorgang"].contains(&key)
}

pub(crate) fn is_no_or_nothing(told: &str) -> bool {
    ["", "nee", "no"].contains(&told)
}

pub(crate) fn meaning(key: &str) -> &'static str {
    match key {
        "kwaliteit" => tr("Wat de bron zelf van het model vindt.", "What the source itself says of the model."),
        "gemeten" => tr("De hoogtemeting (AHN) waar het model op rust, en het jaar ervan.", "The height survey (AHN) the model rests on, and its year."),
        "veranderd" => tr("Of het gebouw is veranderd na de hoogtemeting van het model.", "Whether the building changed after the height survey of the model."),
        "positie" => tr("Alleen bekend van gebouwen met een woning.", "Only known of buildings with a home."),
        "woningen" => tr("Aantal adressen met een woonfunctie; 0 is geen woning.", "Number of units with a residential use; 0 is no home."),
        "bouwlagen" => tr("Geschat door de bron, en alleen tot en met 5 lagen.", "Estimated by the source, and only up to 5 floors."),
        "gebouwhoogte_m" => tr("Van het maaiveld tot het hoogste punt van het dak.", "From the ground to the highest point of the roof."),
        "hoogte_m" => tr("Van het maaiveld tot het dakpeil: 70% van het dak ligt lager.", "From the ground to the roof level: 70% of the roof lies lower."),
        "maaiveld_m" => tr("Bijna de laagste grond binnen 4 m rond het gebouw.", "Nearly the lowest ground within 4 m around the building."),
        "dak_50p_m" => tr("De helft van het dak ligt lager.", "Half of the roof lies lower."),
        "dak_70p_m" => tr("70% van het dak ligt lager.", "70% of the roof lies lower."),
        "scheidingsmuur_m2" => tr("De muren die aan een buurgebouw vastzitten.", "The walls shared with a building next door."),
        "dakrichting" => tr("Per windstreek de oppervlakte van het schuine dak en de helling.", "For each direction the area of the sloped roof and its slope."),
        "kas" => tr("Een kas of hal volgens de topografische kaart, of groter dan 70.000 m².", "A greenhouse or hall by the topographic map, or larger than 70,000 m²."),
        "vrije_hoogte_uit" => tr("Of de hoogte onder het gebouw door is gemeten of door de bron is aangenomen.", "Whether the height below the building was measured or assumed by the source."),
        _ => "",
    }
}

pub(crate) fn properties(of_an_underpass: bool) -> impl Iterator<Item = (&'static str, String, String, bool)> {
    LABELS.iter().filter(move |(key, ..)| is_of_an_underpass(key) == of_an_underpass).map(|(key, nl, en)| {
        let (name, unit) = tr(nl, en).strip_suffix(')').and_then(|label| label.rsplit_once(" (")).filter(|(_, unit)| unit.starts_with('m')).unwrap_or((tr(nl, en), ""));
        (*key, name.to_owned(), unit.to_owned(), *key == "woningen" || unit == "m²" || unit == "m³")
    })
}

pub fn declaration() -> &'static str {
    static TOLD: OnceLock<String> = OnceLock::new();
    TOLD.get_or_init(|| {
        let rows: Vec<Value> = LABELS.iter().map(|(key, nl, en)| json!({"key": key, "label": tr(nl, en)})).collect();
        json!({"xdata_properties": [{"app": BUILDING_APP, "title": tr("Gebouw", "Building"), "rows": rows}]}).to_string()
    })
}

fn metres(z: f64) -> String {
    format!("{z:.2}")
}

fn status(told: &str) -> &str {
    match told {
        "Bouwvergunning verleend" => tr(told, "Building permit granted"),
        "Bouw gestart" => tr(told, "Under construction"),
        "Pand in gebruik" => tr(told, "In use"),
        "Pand in gebruik (niet ingemeten)" => tr(told, "In use (not surveyed)"),
        "Verbouwing pand" => tr(told, "Being rebuilt"),
        "Pand buiten gebruik" => tr(told, "Out of use"),
        "Sloopvergunning verleend" => tr(told, "Demolition permit granted"),
        other => other,
    }
}

fn position(told: &str) -> &str {
    match told {
        "hoek" => tr("hoek", "end of the row"),
        "tussen" => tr("tussen", "in the row"),
        "twee-onder-een-kap" => tr(told, "semi-detached"),
        "vrijstaand" => tr(told, "detached"),
        other => other,
    }
}

fn roof_type(told: &str) -> &str {
    match told {
        "slanted" => tr("schuin", "sloped"),
        "horizontal" => tr("plat", "flat"),
        "multiple horizontal" => tr("plat op meer hoogten", "flat at several levels"),
        "unknown" | "no points" | "no planes" => tr("onbekend", "unknown"),
        other => other,
    }
}

fn origin(clearance: Clearance) -> String {
    match clearance {
        Clearance::Measured { confidence: Some(share) } => tr_format!("gemeten, zekerheid {:.0}%", "measured, confidence {:.0}%", share * 100.0),
        Clearance::Measured { confidence: None } => tr("gemeten", "measured").into(),
        Clearance::Assumed => tr("aangenomen, niet gemeten", "assumed, not measured").into(),
        Clearance::Unstated => tr("onbekende herkomst", "of unknown origin").into(),
    }
}

fn whole_within(room: usize, told: Vec<String>) -> String {
    let all = told.join("; ");
    if all.len() <= room {
        return all;
    }
    let shown = (0..told.len()).rev().map(|shown| (shown, told[..shown].join("; "))).find(|(_, text)| text.len() <= room);
    let (shown, text) = shown.unwrap_or_default();
    let more = told.len() - shown;
    format!("{text}{}", tr_format!(" en nog {more}", " and {more} more"))
}

fn underpasses(b: &Building) -> String {
    let mut told: Vec<(f64, String)> = b.underpasses.iter().filter_map(|u| Some((u.height?, format!("{} m, {}", metres(u.height?), origin(u.clearance))))).collect();
    told.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    told.dedup_by(|a, b| a.1 == b.1);
    match told.is_empty() {
        false => whole_within(ROOM_FOR_A_VALUE, told.into_iter().map(|(_, said)| said).collect()),
        true if b.attributes["b3_bevat_overbouw"] == true => tr("ja, hoogte niet in dit model", "yes, height not in this model").into(),
        true if b.attributes["b3_bevat_overbouw"] == false => tr("nee", "no").into(),
        true => String::new(),
    }
}

fn roof_by_direction(b: &Building) -> String {
    let winds = tr("N NO O ZO Z ZW W NW", "N NE E SE S SW W NW").split(' ').collect::<Vec<_>>();
    let mut found: BTreeMap<usize, (f64, f64)> = BTreeMap::new();
    for part in b.roof_parts.iter().filter(|part| part.slope >= FLAT_BELOW_DEGREES) {
        let (area, sloped) = found.entry((part.faces / 45.0).round() as usize % winds.len()).or_default();
        *area += part.area;
        *sloped += part.area * part.slope;
    }
    found.into_iter().filter(|(_, (area, _))| *area >= 0.5).map(|(wind, (area, sloped))| format!("{} {area:.0} m² {:.0}°", winds[wind], sloped / area)).collect::<Vec<_>>().join(", ")
}

fn lowest_of_the_roof(b: &Building, lod: Lod) -> Option<f64> {
    let points = b.surfaces.iter().filter(|(kind, _)| *kind == Kind::Roof).flat_map(|(_, surface)| surface.iter().flatten());
    (lod == Lod::L22 && b.model == Model::Detailed).then(|| points.map(|p| p[2]).min_by(f64::total_cmp)).flatten()
}

pub fn of(b: &Building, lod: Lod, edition: Option<&str>) -> Vec<(&'static str, String)> {
    let a = &b.attributes;
    let number = |key: &str, decimals: usize| a[key].as_f64().map(|v| format!("{v:.decimals$}")).unwrap_or_default();
    let text = |key: &str| a[key].as_str().unwrap_or("");
    let yes_or_no = |known: Option<bool>| known.map(|yes| if yes { tr("ja", "yes") } else { tr("nee", "no") }.to_owned()).unwrap_or_default();
    let when = |key: &str| yes_or_no(a[key].as_bool());
    let footprint = || b.footprint.iter().map(bag3d::area).sum::<f64>();
    vec![
        ("model", match b.model {
            Model::Detailed => format!("LoD {}", lod.code()),
            Model::Block => tr("blok, zonder dakvorm", "block, no roof shape").into(),
            Model::FootprintOnly => tr("alleen omtrek", "outline only").into(),
        }),
        ("kwaliteit", match a["b3_kwaliteitsindicator"].as_bool() {
            _ if b.model == Model::FootprintOnly => String::new(),
            Some(true) => tr("goed, volgens de bron", "good, by the source").into(),
            Some(false) => tr("mogelijk fout, volgens de bron", "may be wrong, by the source").into(),
            None => tr("niet beoordeeld", "not assessed").into(),
        }),
        ("gemeten", [text("b3_pw_bron").to_uppercase(), number("b3_pw_datum", 0)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")),
        ("veranderd", match b.changed_since_measured() {
            Some(true) => tr("ja, model kan verouderd zijn", "yes, model may be out of date").into(),
            Some(false) => tr("nee", "no").into(),
            None => String::new(),
        }),
        ("bouwjaar", b.year.map(|y| y.to_string()).unwrap_or_default()),
        ("status", status(text("status")).into()),
        ("positie", position(text("b3_gebouwpositie")).into()),
        ("woningen", number("b3_aantal_vbo", 0)),
        ("bouwlagen", number("b3_bouwlagen", 0)),
        ("gebouwhoogte_m", number("b3_h_gebouw", 2)),
        ("hoogte_m", b.ground.zip(b.roof).map(|(ground, roof)| metres(roof - ground)).unwrap_or_default()),
        ("maaiveld_m", b.ground.map(metres).unwrap_or_default()),
        ("dak_min_m", lowest_of_the_roof(b, lod).map(metres).unwrap_or_default()),
        ("dak_50p_m", number("b3_z_dak_50p", 2)),
        ("dak_70p_m", b.roof.map(metres).unwrap_or_default()),
        ("nok_m", number("b3_z_nok", 2)),
        ("dak_max_m", b.ground.zip(a["b3_h_gebouw"].as_f64()).map(|(ground, height)| metres(ground + height)).unwrap_or_default()),
        ("inhoud_m3", number(&format!("b3_volume_lod{}", lod.code().replace('.', "")), 0)),
        ("grond_m2", Some(number("b3_opp_grond", 1)).filter(|told| !told.is_empty()).unwrap_or_else(|| format!("{:.1}", footprint()))),
        ("buitenmuur_m2", number("b3_opp_buitenmuur", 1)),
        ("scheidingsmuur_m2", number("b3_opp_scheidingsmuur", 1)),
        ("daktype", roof_type(text("b3_dak_type")).into()),
        ("dak_plat_m2", number("b3_opp_dak_plat", 1)),
        ("dak_schuin_m2", number("b3_opp_dak_schuin", 1)),
        ("dakrichting", roof_by_direction(b)),
        ("glasdak", when("b3_is_glas_dak")),
        ("kas", when("b3_kas_warenhuis")),
        ("onderdoorgang", underpasses(b)),
        ("uitgave", edition.unwrap_or("").into()),
    ]
}

pub fn of_underpass(u: &Underpass) -> Vec<(&'static str, String)> {
    vec![
        ("vrije_hoogte_m", u.height.map(metres).unwrap_or_default()),
        ("vrije_hoogte_uit", origin(u.clearance)),
        ("doorgang", if u.passes_through { tr("ja", "yes").into() } else { String::new() }),
    ]
}

pub fn record(fields: impl IntoIterator<Item = (&'static str, String)>) -> ExtendedDataRecord {
    crate::bridge::object_data_of(BUILDING_APP, fields)
}
