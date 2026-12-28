use std::collections::BTreeMap;
use std::sync::OnceLock;

use ocs_plugin_api::host::ExtendedDataRecord;
use serde_json::{json, Value};

use crate::gis::bag3d::{self, Building, Clearance, Kind, Lod, Model, Underpass};
use crate::lang::{tr, tr_format};
pub use crate::object_data::BUILDING_APP;

const FLAT_BELOW_DEGREES: f64 = 4.0;

const LABELS: [(&str, &str, &str); 32] = [
    ("vrije_hoogte_m", "Vrije hoogte hier (m)", "Clearance here (m)"),
    ("vrije_hoogte_uit", "Vrije hoogte komt van", "Clearance comes from"),
    ("doorgang", "Open aan meer kanten (proef van de bron)", "Open on more sides (trial by the source)"),
    ("model", "3D-model", "3D model"),
    ("kwaliteit", "Betrouwbaarheid van het model", "Reliability of the model"),
    ("gemeten", "Hoogte gemeten", "Height measured"),
    ("veranderd", "Veranderd sinds de meting", "Changed since measured"),
    ("bouwjaar", "Bouwjaar", "Year of construction"),
    ("status", "Status", "Status"),
    ("positie", "Plaats in de rij", "Position in the row"),
    ("woningen", "Woningen", "Homes"),
    ("bouwlagen", "Bouwlagen (schatting, tot 5)", "Floors (estimate, up to 5)"),
    ("gebouwhoogte_m", "Hoogte tot hoogste dakpunt (m)", "Height to highest roof point (m)"),
    ("hoogte_m", "Hoogte tot 70% van het dak (m)", "Height to 70% of the roof (m)"),
    ("maaiveld_m", "Maaiveld (m NAP)", "Ground level (m NAP)"),
    ("dak_min_m", "Laagste dakpunt (m NAP)", "Lowest roof point (m NAP)"),
    ("dak_50p_m", "Dak, mediaan (m NAP)", "Roof, median (m NAP)"),
    ("dak_70p_m", "Dak, 70% ligt lager (m NAP)", "Roof, 70% lies lower (m NAP)"),
    ("nok_m", "Hoogste gevonden nok (m NAP)", "Highest ridge found (m NAP)"),
    ("dak_max_m", "Hoogste dakpunt (m NAP)", "Highest roof point (m NAP)"),
    ("inhoud_m3", "Inhoud (m³)", "Volume (m³)"),
    ("grond_m2", "Grondoppervlak (m²)", "Ground area (m²)"),
    ("buitenmuur_m2", "Buitenmuur (m²)", "Outer wall (m²)"),
    ("scheidingsmuur_m2", "Muur tegen de buren (m²)", "Party wall (m²)"),
    ("daktype", "Daktype volgens de bron", "Roof type by the source"),
    ("dak_plat_m2", "Plat dak (m²)", "Flat roof (m²)"),
    ("dak_schuin_m2", "Schuin dak (m²)", "Sloped roof (m²)"),
    ("dakrichting", "Schuin dak per richting", "Sloped roof by direction"),
    ("glasdak", "Glazen dak", "Glass roof"),
    ("kas", "Kas of grote hal", "Greenhouse or large hall"),
    ("onderdoorgang", "Onderdoorgang, vrije hoogte", "Underpass, clearance"),
    ("uitgave", "Uitgave van de 3DBAG", "Edition of the 3DBAG"),
];

const OF_AN_UNDERPASS: [&str; 3] = ["vrije_hoogte_m", "vrije_hoogte_uit", "doorgang"];

pub(crate) fn is_of_an_underpass(key: &str) -> bool {
    OF_AN_UNDERPASS.contains(&key)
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
        Clearance::Measured { confidence: Some(share) } => tr_format!("gemeten vanaf de straat, zekerheid {:.0}%", "measured from the street, confidence {:.0}%", share * 100.0),
        Clearance::Measured { confidence: None } => tr("gemeten vanaf de straat", "measured from the street").into(),
        Clearance::Assumed => tr("aangenomen, niet gemeten", "assumed, not measured").into(),
        Clearance::Unstated => tr("herkomst niet gegeven", "origin not given").into(),
    }
}

fn underpasses(b: &Building) -> String {
    let mut told: Vec<(f64, String)> = b.underpasses.iter().filter_map(|u| Some((u.height?, format!("{} m, {}", metres(u.height?), origin(u.clearance))))).collect();
    told.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    told.dedup_by(|a, b| a.1 == b.1);
    match told.is_empty() {
        false => told.into_iter().map(|(_, said)| said).collect::<Vec<_>>().join("; "),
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
            Model::Block => tr("blok zonder dakvorm", "block without roof shape").into(),
            Model::FootprintOnly => tr("geen, alleen de omtrek", "none, only the outline").into(),
        }),
        ("kwaliteit", match a["b3_kwaliteitsindicator"].as_bool() {
            _ if b.model == Model::FootprintOnly => String::new(),
            Some(true) => tr("goed volgens de bron", "good by the source").into(),
            Some(false) => tr("mogelijk onjuist volgens de bron", "possibly wrong by the source").into(),
            None => tr("niet beoordeeld", "not assessed").into(),
        }),
        ("gemeten", [text("b3_pw_bron").to_uppercase(), number("b3_pw_datum", 0)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")),
        ("veranderd", match b.changed_since_measured() {
            Some(true) => tr("ja, het model kan verouderd zijn", "yes, the model may be out of date").into(),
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
