use std::borrow::Cow;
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

fn from_host() -> Option<Option<Lang>> {
    let path = crate::gis::servers::config_dir().parent()?.join("settings.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let code = v.get("language")?.as_str()?;
    Some(if code.eq_ignore_ascii_case("system") { None } else { Some(if code.to_ascii_lowercase().starts_with("nl") { Lang::Nl } else { Lang::En }) })
}

pub fn current() -> Lang {
    static L: OnceLock<Lang> = OnceLock::new();
    *L.get_or_init(resolve)
}

pub fn next() -> Lang {
    resolve()
}

fn resolve() -> Lang {
    from_supercloud().or_else(from_settings).or_else(|| from_host().flatten()).unwrap_or_else(from_locale)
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

const STORED_IN_DUTCH: [(&str, &str); 4] = [
    ("onderkant verhardingsconstructie (subgrade)", "underside of the pavement (subgrade)"),
    ("bovenkant fundering (formatie)", "top of the foundation (formation)"),
    (": sloot", ": ditch"),
    ("zettingskaart", "settlement map"),
];

fn exchanged(text: &str, to: Lang) -> Cow<'_, str> {
    let words = STORED_IN_DUTCH.iter().map(|&(nl, en)| if to == Lang::Nl { (en, nl) } else { (nl, en) });
    words.into_iter().find_map(|(from, into)| Some(Cow::Owned(format!("{}{into}", text.strip_suffix(from)?)))).unwrap_or(Cow::Borrowed(text))
}

pub fn as_stored(text: &str) -> Cow<'_, str> {
    exchanged(text, Lang::Nl)
}

pub fn as_shown(text: &str) -> Cow<'_, str> {
    exchanged(text, current())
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
