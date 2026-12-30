use std::borrow::Cow;
use std::cell::Cell;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Nl,
    En,
}

fn from_settings() -> Option<Lang> {
    let text = std::fs::read_to_string(crate::settings::path()).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    parse(v.get("language")?.as_str()?)
}

fn parse(code: &str) -> Option<Lang> {
    let c = code.trim().to_ascii_lowercase();
    if c.starts_with("nl") {
        Some(Lang::Nl)
    } else if c.starts_with("en") {
        Some(Lang::En)
    } else {
        None
    }
}

#[cfg(windows)]
fn from_locale() -> Lang {
    sys_locale::get_locale().and_then(|code| parse(&code)).unwrap_or(Lang::En)
}

#[cfg(not(windows))]
fn from_locale() -> Lang {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() {
                return if v.to_ascii_lowercase().starts_with("nl") { Lang::Nl } else { Lang::En };
            }
        }
    }
    Lang::En
}

fn from_supercloud() -> Option<Lang> {
    let v = std::env::var("OPENAEC_TAAL").ok().filter(|v| !v.trim().is_empty())?;
    Some(parse(&v).unwrap_or(Lang::En))
}

fn from_host() -> Option<Lang> {
    let path = crate::gis::servers::config_dir().parent()?.join("settings.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let code = v["settings"]["language"].as_str().or_else(|| v["language"].as_str())?;
    if code.eq_ignore_ascii_case("system") { None } else { Some(parse(code).unwrap_or(Lang::En)) }
}

pub(crate) fn code() -> &'static str {
    if current() == Lang::Nl { "nl" } else { "en" }
}

thread_local! {
    static SPEAKING: Cell<Option<Lang>> = const { Cell::new(None) };
}

pub(crate) fn speaking<R>(code: &str, tell: impl FnOnce() -> R) -> R {
    let before = SPEAKING.replace(parse(code));
    let told = tell();
    SPEAKING.set(before);
    told
}

pub fn current() -> Lang {
    static L: OnceLock<Lang> = OnceLock::new();
    SPEAKING.get().unwrap_or_else(|| *L.get_or_init(resolve))
}

pub fn next() -> Lang {
    resolve()
}

fn resolve() -> Lang {
    from_supercloud().or_else(from_settings).or_else(from_host).unwrap_or_else(from_locale)
}

pub fn save(lang: Lang) -> Result<(), String> {
    crate::settings::update(&crate::settings::path(), |settings| {
        settings.insert("language".into(), if lang == Lang::Nl { "nl" } else { "en" }.into());
    })
}

pub fn dutch() -> bool {
    crate::localisation::current() == crate::localisation::Region::Netherlands
}

pub fn save_dutch(on: bool) -> Result<(), String> {
    crate::localisation::save(if on {crate::localisation::Region::Netherlands} else {crate::localisation::Region::International})
}

pub fn tr<'a>(nl: &'a str, en: &'a str) -> &'a str {
    match current() {
        Lang::Nl => nl,
        Lang::En => en,
    }
}

pub fn grouped(value: f64, decimals: usize) -> String {
    crate::things::views::fixed(value, decimals, tr("nl", "en"))
}

pub trait DecimalMark {
    fn with_decimal_mark(&self) -> String;
}

impl DecimalMark for str {
    fn with_decimal_mark(&self) -> String {
        self.replace('.', tr(",", "."))
    }
}

macro_rules! tr_format {
    ($nl:literal, $en:literal $(, $args:expr)* $(,)?) => {
        match $crate::lang::current() {
            $crate::lang::Lang::Nl => format!($nl $(, $args)*),
            $crate::lang::Lang::En => format!($en $(, $args)*),
        }
    };
}

pub(crate) use tr_format;

const PROGRAM_NAMES: [(&str, &str, &str, &str); 11] = [
    ("*", "stelsel", crate::gis::gwsw::SYSTEM_NOT_GIVEN.0, crate::gis::gwsw::SYSTEM_NOT_GIVEN.1),
    ("*", crate::gis::gwsw::SYSTEM_FIELD, crate::gis::gwsw::SYSTEM_NOT_GIVEN.0, crate::gis::gwsw::SYSTEM_NOT_GIVEN.1),
    ("*", "afmeting", crate::gis::gwsw::SIZE_NOT_GIVEN.0, crate::gis::gwsw::SIZE_NOT_GIVEN.1),
    ("corridor", "oppervlak", "onderkant verhardingsconstructie (subgrade)", "underside of the pavement (subgrade)"),
    ("corridor", "oppervlak", "bovenkant fundering (formatie)", "top of the foundation (formation)"),
    ("corridor", "naam", "*: sloot", "*: ditch"),
    ("zetting", "zetting", "zettingskaart", "settlement map"),
    ("ontwerpprofiel", "ontwerpprofiel", "Ontwerpprofiel *", "Design profile *"),
    ("lengteprofiel", "lengteprofiel", "Lengteprofiel *", "Long section *"),
    ("kruispunt", "kruispunt", "Kruispunt * / *", "Junction * / *"),
    ("rotonde", "rotonde", "Rotonde * / *", "Roundabout * / *"),
];

fn filled_in<'a>(pattern: &str, value: &'a str) -> Option<Vec<&'a str>> {
    let Some((start, others)) = pattern.split_once('*') else { return (pattern == value).then(Vec::new) };
    let mut rest = value.strip_prefix(start)?;
    let mut found = Vec::new();
    let mut others = others.split('*').peekable();
    while let Some(piece) = others.next() {
        let (part, after) = if others.peek().is_some() { rest.split_once(piece)? } else { (rest.strip_suffix(piece)?, "") };
        found.push(part);
        rest = after;
    }
    Some(found)
}

fn name_in<'a>(lang: Lang, object: &str, field: &str, value: &'a str) -> Cow<'a, str> {
    PROGRAM_NAMES
        .iter()
        .filter(|(of, key, ..)| matches!(*of, "*") && *key == field || (*of, *key) == (object, field))
        .map(|&(_, _, nl, en)| if lang == Lang::Nl { (en, nl) } else { (nl, en) })
        .find_map(|(other, wanted)| filled_in(other, value).map(|parts| wanted.split('*').zip(parts.into_iter().chain([""])).flat_map(|(own, part)| [own, part]).collect()))
        .map_or(Cow::Borrowed(value), Cow::Owned)
}

pub fn stored_name<'a>(object: &str, field: &str, value: &'a str) -> Cow<'a, str> {
    name_in(Lang::Nl, object, field, value)
}

pub fn shown_name<'a>(object: &str, field: &str, value: &'a str) -> Cow<'a, str> {
    name_in(current(), object, field, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(parse("nl_NL.UTF-8"), Some(Lang::Nl));
        assert_eq!(parse("EN"), Some(Lang::En));
        assert_eq!(parse("de_DE"), None);
    }
}
