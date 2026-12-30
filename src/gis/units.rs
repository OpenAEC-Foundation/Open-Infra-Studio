pub const LENGTHS: &[(&str, f64)] = &[
    ("m", 1.0), ("metre", 1.0), ("metres", 1.0), ("meter", 1.0), ("meters", 1.0),
    ("dm", 0.1), ("decimetre", 0.1), ("decimetres", 0.1), ("decimeter", 0.1), ("decimeters", 0.1),
    ("cm", 0.01), ("centimetre", 0.01), ("centimetres", 0.01), ("centimeter", 0.01), ("centimeters", 0.01),
    ("mm", 0.001), ("millimetre", 0.001), ("millimetres", 0.001), ("millimeter", 0.001), ("millimeters", 0.001),
    ("km", 1000.0), ("kilometre", 1000.0), ("kilometres", 1000.0), ("kilometer", 1000.0), ("kilometers", 1000.0),
    ("inch", 0.0254), ("inches", 0.0254),
    ("mi", 1609.344), ("mile", 1609.344), ("miles", 1609.344),
    ("ft", 0.3048), ("foot", 0.3048), ("feet", 0.3048), ("usft", US_SURVEY_FOOT),
];

const US_SURVEY_FOOT: f64 = 1200.0 / 3937.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Stated {
    Metres(f64),
    Unknown(String),
}

pub fn known_first(stated: Option<Stated>, elsewhere: impl FnOnce() -> Option<Stated>) -> Option<Stated> {
    if let Some(Stated::Metres(_)) = stated {
        return stated;
    }
    match elsewhere() {
        Some(Stated::Metres(metres)) => Some(Stated::Metres(metres)),
        unknown => stated.or(unknown),
    }
}

pub fn length_in_metres(name: &str) -> Option<f64> {
    let word: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let kind_of_foot = ["foot", "feet", "ft"].iter().find_map(|foot| word.split_once(foot)).map(|(before, after)| format!("{before}{after}"));
    let word = match kind_of_foot.as_deref() {
        Some("us" | "ussurvey" | "surveyus") => "usft",
        Some("international") => "ft",
        _ => &word,
    };
    LENGTHS.iter().find(|(known, _)| *known == word).map(|(_, metres)| *metres)
}

pub(crate) fn foot_name(metres: f64) -> Option<&'static str> {
    if (metres - US_SURVEY_FOOT).abs() < 1e-8 {
        Some(crate::lang::tr("Amerikaanse landmeetvoet", "US survey foot"))
    } else if (metres - 0.3048).abs() < 1e-8 {
        Some(crate::lang::tr("internationale voet", "international foot"))
    } else {
        None
    }
}

pub fn stated(unit: &str) -> Option<Stated> {
    let unit = unit.trim();
    let name = match unit.rsplit([':', '#', '/']).next()? {
        "9001" => "metre",
        "9002" => "foot",
        "9003" => "US survey foot",
        name => name,
    };
    (!unit.is_empty()).then(|| length_in_metres(name).map_or_else(|| Stated::Unknown(unit.to_owned()), Stated::Metres))
}
