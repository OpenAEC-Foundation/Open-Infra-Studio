use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use ocs_plugin_api::host::codec::Handle;
use serde_json::{Map, Value};

use super::landmeten::Format;
use super::stationing::Typed;
use super::CivielOptions;
use crate::gis::crs::{self, XY};
use crate::gis::routes::LedTo;

#[derive(Clone)]
pub struct Args {
    pub words: Vec<String>,
    kv: HashMap<String, String>,
    typed: Option<String>,
}

pub const CHOSEN_FILE: &str = "CHOSEN_FILE:";

pub fn split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.next_if_eq(&'"').is_some() => cur.push('"'),
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn quoted(value: &str) -> String {
    if value.is_empty() || value.contains(|c: char| c.is_whitespace() || c == '"') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

pub fn spelled(args: &BTreeMap<String, String>) -> String {
    args.iter().map(|(k, v)| format!("{k}={}", quoted(v))).collect::<Vec<_>>().join(" ")
}

pub(super) fn num(t: &str) -> Result<f64, String> {
    let t = t.trim();
    t.parse::<f64>().or_else(|_| t.replace(',', ".").parse::<f64>()).map_err(|_| crate::lang::tr_format!("geen getal: '{t}'", "not a number: '{t}'"))
}

fn point(t: &str) -> Result<Vec<f64>, String> {
    let parts: Vec<&str> = t.split(',').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(crate::lang::tr_format!("geen punt x,y of x,y,z: '{t}'", "not a point x,y or x,y,z: '{t}'"));
    }
    parts.iter().map(|p| p.trim().parse::<f64>().map_err(|_| crate::lang::tr_format!("geen punt x,y: '{t}'", "not a point x,y: '{t}'"))).collect()
}

const SETTINGS: &[&str] = &[
    "SCHAAL", "STATUS", "FORMAAT", "LABELS", "MAXRIBBE", "AFSTAND", "INTERVAL", "HOOFD",
    "STREEP", "STATIONERING", "STAP", "OVERHOGING", "BOOG", "OM", "LINKS", "RECHTS",
    "DOVERHOGING", "PERRIJ", "VERSCHUIVING", "BANDEN", "CEL", "PEIL", "SJABLOON", "FREQUENTIE",
];

impl Args {
    pub fn line_with(&self, command: &str, set: &[(&str, &str)], without: &[&str]) -> String {
        let mut kept: BTreeMap<String, String> = self.kv.iter().filter(|(k, _)| *k != "ID" && !without.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        kept.extend(set.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let words = self.words.iter().map(|word| quoted(word));
        std::iter::once(command.to_owned()).chain(words).chain(Some(spelled(&kept)).filter(|keys| !keys.is_empty())).collect::<Vec<_>>().join(" ")
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> { self.kv.keys().map(String::as_str) }
    pub fn parse(s: &str) -> Args {
        let (s, chosen) = s.split_once(CHOSEN_FILE).map_or((s, None), |(before, file)| (before, Some(file.trim_start())));
        let mut words = Vec::new();
        let mut kv = HashMap::new();
        for w in split(s) {
            match w.split_once('=') {
                Some((k, v)) if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                    kv.insert(k.to_ascii_uppercase(), v.to_string());
                }
                _ => words.push(w),
            }
        }
        words.extend(chosen.filter(|file| !file.is_empty()).map(str::to_string));
        Args { words, kv, typed: None }
    }

    pub fn of_a_line(line: &str) -> Args {
        let (before, chosen) = line.split_once(CHOSEN_FILE).unwrap_or((line, ""));
        let (mut typed, _) = crate::bridge::split_id(before);
        if !chosen.trim().is_empty() {
            typed = format!("{typed} {}", quoted(chosen.trim()));
        }
        let rest = line.trim_start().split_once(char::is_whitespace).map_or("", |(_, rest)| rest.trim());
        Args { typed: Some(typed), ..Args::parse(rest) }
    }

    pub fn of(pairs: &[(&str, String)]) -> Args {
        Args { words: Vec::new(), kv: pairs.iter().map(|(k, v)| (k.to_ascii_uppercase(), v.clone())).collect(), typed: None }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.kv.is_empty()
    }

    pub fn without(&self, keys: &[&str]) -> Args {
        Args { words: self.words.clone(), kv: self.kv.iter().filter(|(k, _)| !keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect(), typed: self.typed.clone() }
    }

    pub fn or(mut self, earlier: &BTreeMap<String, String>) -> Args {
        for (k, v) in earlier {
            self.kv.entry(k.clone()).or_insert_with(|| v.clone());
        }
        self
    }

    pub fn spelled_without(&self, keys: &[&str]) -> String {
        spelled(&self.without(keys).kv.into_iter().collect())
    }

    pub fn only(&self, keys: &[&str]) -> BTreeMap<String, String> {
        self.kv.iter().filter(|(k, _)| keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn str(&self, k: &str) -> Option<&str> {
        self.kv.get(k).map(String::as_str)
    }

    pub fn datum_name(&self, key: &str) -> Result<Option<String>, String> {
        let Some(encoded) = self.str(&format!("{key}_HEX")) else {
            return Ok(self.str(key).map(str::to_owned));
        };
        if self.str(key).is_some() {
            return Err(crate::lang::tr_format!("{key} en {key}_HEX zijn beide opgegeven", "{key} and {key}_HEX are both given"));
        }
        let name = hex::decode(encoded).ok().and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| crate::lang::tr_format!("{key}_HEX: ongeldige UTF-8", "{key}_HEX: invalid UTF-8"))?;
        Ok(Some(name))
    }

    pub fn f64(&self, k: &str) -> Result<Option<f64>, String> {
        self.str(k).map(num).transpose().map_err(|e| format!("{k}: {e}"))
    }

    pub fn list(&self, k: &str) -> Result<Option<Vec<f64>>, String> {
        self.str(k).map(|v| v.split(';').filter(|t| !t.trim().is_empty()).map(num).collect()).transpose().map_err(|e| format!("{k}: {e}"))
    }

    pub fn points(&self, k: &str) -> Result<Option<Vec<XY>>, String> {
        self.str(k)
            .map(|v| v.split(';').filter(|t| !t.trim().is_empty()).map(|t| point(t).map(|p| [p[0], p[1]])).collect())
            .transpose()
            .map_err(|e| format!("{k}: {e}"))
    }

    pub fn pairs(&self, k: &str) -> Result<Option<Vec<(f64, f64)>>, String> {
        self.pairs_of(k, num)
    }

    pub fn heights_at_stations(&self, k: &str) -> Result<Option<Vec<(Typed, f64)>>, String> {
        self.pairs_of(k, Typed::parse)
    }

    fn pairs_of<T>(&self, k: &str, first: impl Fn(&str) -> Result<T, String>) -> Result<Option<Vec<(T, f64)>>, String> {
        self.str(k)
            .map(|v| {
                v.split(';')
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| {
                        let (a, b) = t.split_once(':').ok_or_else(|| crate::lang::tr_format!("verwacht station:hoogte, kreeg '{t}'", "expected station:height, got '{t}'"))?;
                        Ok((first(a)?, num(b)?))
                    })
                    .collect()
            })
            .transpose()
            .map_err(|e: String| format!("{k}: {e}"))
    }

    pub fn station(&self, k: &str) -> Result<Option<Typed>, String> {
        self.str(k).map(Typed::parse).transpose().map_err(|e| format!("{k}: {e}"))
    }

    pub fn handle(&self, k: &str) -> Result<Option<Handle>, String> {
        self.str(k).map(parse_handle).transpose().map_err(|e| format!("{k}: {e}"))
    }

    pub fn coords(&self) -> Result<Vec<Vec<f64>>, String> {
        self.words.iter().filter(|w| w.contains(',')).map(|w| point(w)).collect()
    }

    pub fn loose_path(&self) -> Option<String> {
        let path = self.words.iter().filter(|w| !crs::is_code(w)).map(String::as_str).collect::<Vec<_>>().join(" ");
        (!path.trim().is_empty()).then_some(path)
    }

    pub fn id(&self) -> Option<String> {
        self.str("ID").filter(|v| !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).map(str::to_string)
    }

    pub fn file_options(&self, base: &CivielOptions, file: &str, own: &[&str]) -> Result<CivielOptions, String> {
        let mut args = self.without(&["CRS"]);
        let joined = self.loose_path().as_deref() == Some(file);
        let tail = args.words.iter().map(String::as_str)
            .filter(|w| if joined { crs::is_code(w) } else { *w != file }).collect::<Vec<_>>().join(" ");
        args.words.clear();
        let mut o = args.apply(base, own)?;
        for value in self.str("CRS").into_iter().chain([tail.as_str()]).filter(|v| !v.is_empty()) {
            let name = value.split_once([':', '=']).filter(|(k, _)| k.trim().eq_ignore_ascii_case("CRS"))
                .map_or(value, |(_, v)| v).trim();
            let code = crs::explicit_code(name).or_else(|| crs::code_for_name(name))
                .ok_or_else(|| crate::lang::tr_format!("Onbekend bronstelsel «{value}».", "Unknown source system «{value}»."))?;
            if o.source_crs.as_ref().is_some_and(|other| other != &code) {
                return Err(crate::lang::tr("Geef één bronstelsel op.", "Give one source system.").into());
            }
            o.source_crs = Some(code);
        }
        if o.source_crs.is_none() && self.str("CRS").is_some() {
            return Err(crate::lang::tr("CRS: geef een bronstelsel op", "CRS: give a source system").into());
        }
        Ok(o)
    }

    pub fn apply(&self, base: &CivielOptions, own: &[&str]) -> Result<CivielOptions, String> {
        if let Some(code) = self.str("CRS").or_else(|| self.words.iter().map(String::as_str).find(|w| {
            crs::is_code(w) || w.split_once(':').is_some_and(|(key, _)| key.eq_ignore_ascii_case("CRS"))
        })) {
            return Err(crate::lang::tr_format!("Deze opdracht accepteert geen bronstelsel («{code}»).", "This command does not accept a source system («{code}»)."));
        }
        let mut o = CivielOptions { source_crs: None, typed: self.typed.clone(), ..base.clone() };
        for (k, v) in &self.kv {
            let k = k.as_str();
            let f = || num(v).map_err(|e| format!("{k}: {e}"));
            match k {
                "ID" => {}
                k if own.contains(&k) => {}
                "SCHAAL" => o.nlcs.scale = f()?.max(1.0),
                "STATUS" => o.nlcs.status = crate::nlcs::Status::from_code(&v.to_ascii_uppercase()).ok_or(crate::lang::tr("STATUS: B, N, T of V", "STATUS: B, N, T or V"))?,
                "FORMAAT" => {
                    o.format = match v.to_ascii_uppercase().as_str() {
                        "AUTO" => Format::Auto,
                        "PNEZD" | "PNEZ" => Format::Pnezd,
                        "PENZD" | "PENZ" | "PXYZD" => Format::Penzd,
                        "NEZD" | "NEZ" => Format::Nezd,
                        "ENZD" | "ENZ" | "XYZ" => Format::Enzd,
                        _ => return Err(crate::lang::tr("FORMAAT: AUTO, PNEZD, PENZD, NEZD of ENZD", "FORMAAT: AUTO, PNEZD, PENZD, NEZD or ENZD").into()),
                    }
                }
                "LABELS" => o.point_labels = !matches!(v.to_ascii_lowercase().as_str(), "nee" | "no" | "0" | "false" | "uit"),
                "MAXRIBBE" => o.max_edge = f()?.max(0.0),
                "AFSTAND" => o.ahn_spacing = f()?.max(0.5),
                "INTERVAL" => o.interval = f()?.max(0.01),
                "HOOFD" => o.major_every = f()?.max(1.0) as u32,
                "STREEP" => o.tick = f()?.max(0.5),
                "STATIONERING" => o.label_every = f()?.max(1.0),
                "STAP" => o.step = f()?.max(0.05),
                "OVERHOGING" => o.exaggeration = f()?.max(1.0),
                "BOOG" => o.vertical_curve = f()?.max(0.0),
                "OM" => o.section_every = f()?.max(0.5),
                "LINKS" => o.left = f()?.max(0.5),
                "RECHTS" => o.right = f()?.max(0.5),
                "DOVERHOGING" => o.section_exaggeration = f()?.max(1.0),
                "PERRIJ" => o.per_row = f()?.max(1.0) as usize,
                "VERSCHUIVING" => o.offsets = self.list("VERSCHUIVING")?.unwrap_or_default(),
                "BANDEN" => o.bands = f()?.clamp(2.0, 9.0) as usize,
                "CEL" => o.volume_cell = f()?.max(0.1),
                "PEIL" => o.level = f()?,
                "SJABLOON" => o.assembly = v.to_ascii_lowercase(),
                "FREQUENTIE" => o.corridor_every = f()?.max(0.5),
                k => {
                    let mut known: Vec<&str> = own.to_vec();
                    known.extend(SETTINGS);
                    known.push("ID");
                    return Err(crate::lang::tr_format!("onbekend argument {k}=; bekend: {}", "unknown argument {k}=; known: {}", known.join(", ")));
                }
            }
        }
        Ok(o)
    }
}

pub fn parse_handle(v: &str) -> Result<Handle, String> {
    u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).map(Handle::from).map_err(|_| crate::lang::tr_format!("geen handle: '{v}'", "not a handle: '{v}'"))
}

pub fn handle_text(h: Handle) -> String {
    format!("{:X}", u64::from(h))
}

thread_local! {
    static DATA: RefCell<Map<String, Value>> = RefCell::new(Map::new());
    static LED_TO: RefCell<BTreeMap<String, LedTo>> = const { RefCell::new(BTreeMap::new()) };
}

pub(crate) fn note_site(site: Option<&crate::gis::site::Site>) {
    let location = site.map(|s| {
        let [width, height] = s.size_in_metres();
        serde_json::json!({"naam": s.label, "crs": s.crs, "x": s.origin_e, "y": s.origin_n, "breedte": width, "hoogte": height, "absoluut": s.absolute})
    });
    note("projectlocatie", location.unwrap_or(Value::Null));
}

pub fn note(key: &str, value: impl Into<Value>) {
    DATA.with(|d| {
        d.borrow_mut().insert(key.to_string(), value.into());
    });
}

pub fn led_to(form: &str) -> LedTo {
    LED_TO.with(|all| all.borrow_mut().entry(form.to_owned()).or_default().clone())
}

pub fn take() -> Map<String, Value> {
    let mut data = DATA.with(|d| std::mem::take(&mut *d.borrow_mut()));
    let led_to = LED_TO.with(|all| std::mem::take(&mut *all.borrow_mut()));
    let followed: Map<String, Value> = led_to.into_iter().map(|(form, led_to)| (form, led_to.addresses())).filter(|(_, addresses)| !addresses.is_empty()).map(|(form, addresses)| (form, addresses.into())).collect();
    if !followed.is_empty() {
        data.insert(FOLLOWED.into(), followed.into());
    }
    data
}

const WARNING: &str = "warning";

pub fn warn(said: String) {
    note(WARNING, format!("{} {said}", crate::lang::tr("Let op:", "Warning:")));
}

pub fn warning(data: &Map<String, Value>) -> Option<&str> {
    data.get(WARNING)?.as_str()
}

const FOLLOWED: &str = "followed_beyond_the_form";

pub fn followed(data: &Map<String, Value>) -> Option<String> {
    let says = |(form, addresses): (&String, &Value)| {
        let addresses = addresses.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        crate::lang::tr_format!("{form} · de leverancier stuurt nu door naar {addresses}. Dat adres noemt deze bron nog niet; het is wel gevolgd.", "{form} · the supplier now leads on to {addresses}. This source does not name that address yet; it was followed.")
    };
    Some(data.get(FOLLOWED)?.as_object()?.iter().map(says).collect::<Vec<_>>().join(" "))
}

pub fn run(label: &str, f: impl FnOnce() -> Result<String, String>) -> (Result<String, String>, Map<String, Value>) {
    let _ = take();
    let r = crate::bridge::as_one_step(label, || std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))).unwrap_or_else(|p| {
        Err(p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into()))
    });
    let data = take();
    let with_all = |message: String| with_notes_from(message, &data) + &followed(&data).map_or(String::new(), |said| format!(" {said}"));
    (r.map(with_all), data)
}

const HEIGHT_UNIT: &str = "hoogte_eenheid_melding";
pub const POINT_CLASSES: &str = "punten_per_klasse";
pub const OLDER_EDITION: &str = "ahn_editie_melding";
pub const LEFT_EMPTY: &str = "ahn_leeg_melding";
pub const WITHHELD: &str = "vervallen_punten_melding";

fn notes_after_the_message(data: &Map<String, Value>) -> impl Iterator<Item = &str> {
    ["hoogtereferentie_melding", HEIGHT_UNIT, LEFT_EMPTY, POINT_CLASSES, WITHHELD, super::stationing::NOT_USED].into_iter().filter_map(|k| data.get(k)?.as_str())
}

pub fn notes_in(data: &Map<String, Value>) -> impl Iterator<Item = &str> {
    data.get(OLDER_EDITION).and_then(Value::as_str).into_iter().chain(notes_after_the_message(data))
}

fn with_notes_from(mut message: String, data: &Map<String, Value>) -> String {
    for note in notes_after_the_message(data) {
        if !message.contains(note) {
            message.push(' ');
            message.push_str(note);
        }
    }
    match data.get(OLDER_EDITION).and_then(Value::as_str) {
        Some(edition) if !message.contains(edition) => format!("{edition} {message}"),
        _ => message,
    }
}

pub fn note_height_unit(unit: &crate::gis::crs::HeightUnit) {
    if let Some(said) = unit.assumption() {
        add_note(HEIGHT_UNIT, said);
    }
}

pub fn add_note(key: &str, said: String) {
    let before = DATA.with(|d| d.borrow().get(key).and_then(Value::as_str).map(str::to_owned));
    match before {
        Some(before) if before.contains(&said) => {}
        Some(before) => note(key, format!("{before} {said}")),
        None => note(key, said),
    }
}

pub fn noted() -> Map<String, Value> {
    DATA.with(|d| d.borrow().clone())
}

pub fn with_notes(message: String) -> String {
    DATA.with(|d| with_notes_from(message, &d.borrow()))
}

pub fn result_dir() -> PathBuf {
    crate::gis::servers::config_dir().join("api")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Script(String),
    Job(String),
}

pub fn write(reply: &Reply, ok: bool, message: &str, data: Map<String, Value>) {
    crate::bridge::back_to_the_sheet();
    let message = std::iter::once(message).chain(warning(&data)).collect::<Vec<_>>().join("\n");
    let body = serde_json::json!({ "ok": ok, "message": message, "data": Value::Object(data) });
    let id = match reply {
        Reply::Job(job) => return crate::agent::jobs::finish(job, body),
        Reply::Script(id) => id,
    };
    let dir = result_dir();
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!(".{id}.tmp"));
    if std::fs::write(&tmp, serde_json::to_vec_pretty(&body).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{id}.json")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let a = Args::parse(r#"AS=E9E pi=0,0;100,0;150,50 R=50 OM=12,5 "C:\Mijn map\punten.csv" 105000,425000,1.5 ID=t-1"#);
        assert_eq!(a.handle("AS").unwrap(), Some(Handle::from(0xE9E)));
        assert_eq!(a.points("PI").unwrap().unwrap(), vec![[0.0, 0.0], [100.0, 0.0], [150.0, 50.0]]);
        assert_eq!(a.f64("OM").unwrap(), Some(12.5));
        assert_eq!(a.words[0], r"C:\Mijn map\punten.csv");
        assert_eq!(a.coords().unwrap(), vec![vec![105000.0, 425000.0, 1.5]]);
        assert_eq!(a.id().as_deref(), Some("t-1"));
        let o = a.apply(&CivielOptions::default(), &["AS", "PI", "R"]).unwrap();
        assert_eq!(o.section_every, 12.5);
        let err = Args::parse("FOO=1").apply(&CivielOptions::default(), &[]).unwrap_err();
        assert!(err.contains(crate::lang::tr("onbekend argument FOO", "unknown argument FOO")) && err.contains("INTERVAL"));
        assert_eq!(Args::parse("PVI=0:1.5;100:2,5").pairs("PVI").unwrap().unwrap(), vec![(0.0, 1.5), (100.0, 2.5)]);
        assert!(Args::parse("ID=../x").id().is_none());
        assert_eq!(handle_text(Handle::from(0xE9E)), "E9E");
    }

    #[test]
    fn a_name_written_in_a_command_is_read_back_as_it_was() {
        for name in ["Weg", "Sewer 1", "Riool \"Oost\" 2", "\"Oost\"", "a\"b", "", " ", "x=1 y=2", "C:\\Mijn map\\punten.csv", "\""] {
            let back = Args::parse(&format!("A=1 RIOOL={} REFERENTIE=ONTWERP", quoted(name)));
            assert_eq!((back.str("RIOOL"), back.str("REFERENTIE"), back.words.len()), (Some(name), Some("ONTWERP"), 0), "{name}");
        }
    }
}
