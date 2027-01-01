use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

const OBJECTS: &str = include_str!("../assets/nlcs/objects.tsv");
const COLORS: &str = include_str!("../assets/nlcs/colors.tsv");
const BGT: &str = include_str!("../assets/nlcs/bgt.tsv");
const GWSW: &str = include_str!("../assets/nlcs/gwsw.tsv");
const LINETYPES: &str = include_str!("../assets/nlcs/linetypes.tsv");
const DISCIPLINES: &str = include_str!("../assets/nlcs/disciplines.tsv");
const GROUPS: &str = include_str!("../assets/nlcs/groups.tsv");

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Status {
    B,
    N,
    T,
    V,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Status::B => "B",
            Status::N => "N",
            Status::T => "T",
            Status::V => "V",
        }
    }
    fn index(self) -> usize {
        self as usize
    }
    pub const ALL: [Status; 4] = [Status::B, Status::N, Status::T, Status::V];
    pub fn nlcs_label(self) -> &'static str {
        match self {
            Status::B => "B — bestaand",
            Status::N => "N — nieuw",
            Status::T => "T — tijdelijk",
            Status::V => "V — te verwijderen",
        }
    }
    pub fn label(self) -> &'static str {
        let english = match self {
            Status::B => "B — existing",
            Status::N => "N — new",
            Status::T => "T — temporary",
            Status::V => "V — to be removed",
        };
        crate::lang::tr(self.nlcs_label(), english)
    }
}

pub(crate) const DESCRIBES_AN_OBJECT: &str = "NLCS object ";

pub fn group_name(code: &str) -> &'static str {
    GROUPS.lines().skip(1).find_map(|l| l.split_once('\t').filter(|(c, _)| *c == code).map(|(_, d)| d.trim())).unwrap_or("")
}

pub fn humanize(name: &str) -> String {
    let lower = name.replace('_', " ").to_lowercase();
    let mut c = lower.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

impl Status {
    pub fn from_code(code: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|s| s.code() == code)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerName {
    pub status: Status,
    pub discipline: String,
    pub group: String,
    pub object: String,
    pub element: String,
}

pub fn parse_layer(name: &str) -> Result<LayerName, String> {
    let parts: Vec<&str> = name.split('-').collect();
    if parts.len() < 5 {
        return Err(crate::lang::tr("geen NLCS-laagnaam (STATUS-DISCIPLINE-HOOFDGROEP-OBJECT-ELEMENT)", "not an NLCS layer name (STATUS-DISCIPLINE-MAIN GROUP-OBJECT-ELEMENT)").into());
    }
    let status = Status::from_code(parts[0]).ok_or_else(|| crate::lang::tr_format!("tekenstatus '{}' bestaat niet (B, N, T of V)", "drawing status '{}' does not exist (B, N, T or V)", parts[0]))?;
    let (discipline, group) = (parts[1], parts[2]);
    if !disciplines().iter().any(|(c, _)| *c == discipline) {
        return Err(crate::lang::tr_format!("discipline '{discipline}' bestaat niet", "discipline '{discipline}' does not exist"));
    }
    if group_name(group).is_empty() {
        return Err(crate::lang::tr_format!("hoofdgroep '{group}' bestaat niet", "main group '{group}' does not exist"));
    }
    let element = element_code(parts[parts.len() - 1]).to_string();
    let object = parts[3..parts.len() - 1].join("-");
    Ok(LayerName { status, discipline: discipline.into(), group: group.into(), object, element })
}

pub fn is_sheet_layer(name: &str) -> bool {
    let parts: Vec<&str> = name.split('-').collect();
    let status = parts[0].len() == 1 && parts[0].bytes().all(|b| b.is_ascii_uppercase());
    if !status || parts.len() < 4 {
        return false;
    }
    let (discipline, group, object) = (parts[1], parts[2], parts[3]);
    let element = if parts.len() == 4 { "" } else { parts[parts.len() - 1] };
    let boundary = match object {
        "GRENS" => matches!(element, "" | "A"),
        _ => object.starts_with("GRENS_") && matches!(element, "" | "G"),
    };
    matches!(discipline, "AL" | "ZZ") || group == "AL" || (group == "ZZ" && !boundary)
}

pub(crate) fn element_code(element: &str) -> &str {
    match element {
        "T18" | "T25" | "T30" | "T35" | "T50" | "T70" => "T",
        _ => element,
    }
}

fn is_label(parts: &[&str]) -> bool {
    parts.len() >= 5 && ANNOTATION_ELEMENTS.contains(&element_code(parts[parts.len() - 1]))
}

pub fn is_klic_detail(layer: &str, data: &BTreeMap<String, String>) -> bool {
    let parts: Vec<&str> = layer.split('-').collect();
    data.get("bron").is_some_and(|v| v == "KLIC") && data.get("soort").is_some_and(|v| v == "extra_detailinfo") && !is_label(&parts)
}

pub fn is_sheet_entity(layer: &str, data: &BTreeMap<String, String>) -> bool {
    is_sheet_layer(layer) && !is_klic_detail(layer, data)
}

pub const ANNOTATION_ELEMENTS: &[&str] = &["T", "M", "L"];

pub fn element_for(obj: &Object, wanted: Element) -> Element {
    [wanted, Element::G, Element::S, Element::A].into_iter().find(|e| element_allowed(obj, e.code())).unwrap_or(wanted)
}

pub fn element_allowed(obj: &Object, element: &str) -> bool {
    ANNOTATION_ELEMENTS.contains(&element) || obj.element.split('/').any(|e| e.trim() == element) || (obj.element.trim().is_empty() && element == "G")
}

pub fn disciplines() -> &'static [(&'static str, &'static str)] {
    static D: OnceLock<Vec<(&str, &str)>> = OnceLock::new();
    D.get_or_init(|| {
        DISCIPLINES
            .lines()
            .skip(1)
            .filter_map(|l| {
                let (code, desc) = l.split_once('\t')?;
                let short = desc.split([',', '.', ':']).next().unwrap_or(desc).trim();
                Some((code, short))
            })
            .collect()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    G,
    S,
    T,
    A,
}

impl Element {
    pub fn code(self) -> &'static str {
        match self {
            Element::G => "G",
            Element::S => "S",
            Element::T => "T",
            Element::A => "A",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Style {
    pub lineweight: Option<f64>,
    pub color: Option<u8>,
    pub linetype: String,
}

#[derive(Clone, Debug)]
pub struct Object {
    pub id: u32,
    pub group: String,
    pub name: String,
    pub parent: Option<u32>,
    pub element: String,
    pub discipline: String,
    pub styles: [Style; 4],
}

const NETWORKS: [&str; 5] = ["AM", "BV", "KL", "OV", "RI"];
const LINES: [&str; 3] = ["LEIDING", "LEIDINGEN", "TEEN"];
const WALLS: [&str; 2] = ["MUUR", "PERKOENPALENRIJ"];
const LINE_ENDINGS: [&str; 18] = ["AFZETTING", "BALUSTRADE", "BELIJNING", "HAAG", "HEK", "INSTEEK", "KABEL", "KANT", "KANTOPSLUITING", "KRUIN", "LANGS", "LIJN", "RASTER", "RIJ", "ROUTE", "SCHEIDING", "SNEDE", "STREEP"];

pub fn is_a_line(group: &str, object: &str) -> bool {
    let object = object.to_ascii_uppercase();
    let words = || object.split(|c: char| !c.is_ascii_uppercase());
    let means_a_line = |word: &str| LINES.contains(&word) || LINE_ENDINGS.iter().any(|ending| word.ends_with(ending));
    NETWORKS.contains(&group.to_ascii_uppercase().as_str()) || words().any(means_a_line) && !words().any(|word| WALLS.contains(&word))
}

struct Tables {
    by_id: HashMap<u32, Object>,
    by_name: HashMap<(String, String), u32>,
    colors: Vec<(u8, u8, u8)>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut by_id = HashMap::new();
        let mut by_name = HashMap::new();
        for line in OBJECTS.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() < 18 {
                continue;
            }
            let Ok(id) = c[0].parse::<u32>() else { continue };
            let style = |i: usize| Style {
                lineweight: c[i].replace(',', ".").parse().ok(),
                color: c[i + 1].parse().ok(),
                linetype: c[i + 2].to_string(),
            };
            let obj = Object {
                id,
                group: c[1].to_string(),
                name: c[2].to_string(),
                parent: c[3].parse().ok(),
                element: c[4].to_string(),
                discipline: c[5].to_string(),
                styles: [style(6), style(9), style(12), style(15)],
            };
            by_name.entry((obj.group.to_uppercase(), obj.name.to_uppercase())).or_insert(id);
            by_id.insert(id, obj);
        }
        let mut colors = vec![(255u8, 255u8, 255u8); 256];
        for line in COLORS.lines().skip(1) {
            let mut it = line.split('\t');
            if let (Some(n), Some(hex)) = (it.next().and_then(|n| n.parse::<usize>().ok()), it.next()) {
                let h = hex.trim_start_matches('#');
                if let (Ok(r), Ok(g), Ok(b), true) = (
                    u8::from_str_radix(h.get(0..2).unwrap_or(""), 16),
                    u8::from_str_radix(h.get(2..4).unwrap_or(""), 16),
                    u8::from_str_radix(h.get(4..6).unwrap_or(""), 16),
                    n < 256,
                ) {
                    colors[n] = (r, g, b);
                }
            }
        }
        Tables { by_id, by_name, colors }
    })
}

pub fn object(id: u32) -> Option<&'static Object> {
    tables().by_id.get(&id)
}

pub fn object_by_name(group: &str, name: &str) -> Option<&'static Object> {
    tables().by_name.get(&(group.to_uppercase(), name.to_uppercase())).and_then(|id| object(*id))
}

pub fn color_rgb(n: u8) -> (u8, u8, u8) {
    tables().colors[n as usize]
}

#[derive(Clone, Debug)]
pub struct LayerSpec {
    pub name: String,
    pub color: u8,
    pub rgb: (u8, u8, u8),
    pub true_color: Option<(u8, u8, u8)>,
    pub lineweight: Option<i16>,
    pub linetype: String,
    pub object_id: u32,
}

pub fn layer(obj: &Object, status: Status, discipline: &str, element: Element) -> LayerSpec {
    let order = [status.index(), Status::N.index(), Status::B.index(), Status::T.index(), Status::V.index()];
    let pick = |f: &dyn Fn(&Style) -> bool| order.iter().map(|i| &obj.styles[*i]).find(|s| f(s));
    let color = pick(&|s| s.color.is_some()).and_then(|s| s.color).unwrap_or(7);
    let of_object = || pick(&|s| s.lineweight.is_some()).and_then(|s| s.lineweight);
    let (lineweight, continuous) = match element {
        Element::S => (Some(if status == Status::B { 0.18 } else { 0.25 }), true),
        Element::A => (Some(0.18), true),
        Element::G | Element::T => (of_object(), false),
    };
    let linetype = pick(&|s| !continuous && !s.linetype.is_empty()).map(|s| s.linetype.clone()).unwrap_or_else(|| "CONTINUOUS".into());
    let discipline = if obj.group == "AL" { "XX" } else { discipline };
    LayerSpec {
        name: format!("{}-{}-{}-{}-{}", status.code(), discipline, obj.group, obj.name, element.code()),
        color,
        rgb: color_rgb(color),
        true_color: None,
        lineweight: lineweight.map(|mm| (mm * 100.0).round() as i16),
        linetype,
        object_id: obj.id,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pen {
    pub color: Option<u8>,
    pub lineweight: Option<i16>,
    pub linetype: Option<String>,
}

pub fn text_layer(obj: &Object, status: Status, discipline: &str, mm: f64) -> LayerSpec {
    let mut spec = layer(obj, status, discipline, Element::T);
    spec.name.push_str(&format!("{:.0}", mm * 10.0));
    if let Some((color, lineweight)) = text_class(mm) {
        (spec.color, spec.rgb, spec.lineweight, spec.linetype) = (color, color_rgb(color), Some(lineweight), "CONTINUOUS".into());
    }
    spec
}

pub fn pen(obj: &Object, status: Status, element: &str) -> Pen {
    let continuous = || Some("CONTINUOUS".to_string());
    let of = |element| {
        let drawn = layer(obj, status, "", element);
        Pen { color: Some(drawn.color), lineweight: drawn.lineweight, linetype: Some(drawn.linetype) }
    };
    match element {
        "G" => of(Element::G),
        "S" => of(Element::S),
        "A" | "AD" => Pen { color: None, ..of(Element::A) },
        "M" => Pen { color: Some(7), lineweight: Some(18), linetype: continuous() },
        _ => element
            .strip_prefix('T')
            .and_then(|class| class.strip_suffix('V').unwrap_or(class).parse::<f64>().ok())
            .map(|class| class / 10.0)
            .filter(|mm| crate::nlcs_check::TEXT_CLASSES.contains(mm))
            .and_then(text_class)
            .map_or_else(Pen::default, |(color, lineweight)| Pen { color: Some(color), lineweight: Some(lineweight), linetype: continuous() }),
    }
}

pub fn layer_named(name: &str) -> Option<LayerSpec> {
    let parsed = parse_layer(name).ok()?;
    let obj = object_by_name(&parsed.group, &parsed.object)?;
    Some(layer_of(obj, &parsed, name))
}

pub fn layer_of(obj: &Object, parsed: &LayerName, name: &str) -> LayerSpec {
    let element = match parsed.element.as_str() {
        "S" => Element::S,
        "A" => Element::A,
        "T" => Element::T,
        _ => Element::G,
    };
    let mut spec = LayerSpec { name: name.to_string(), ..layer(obj, parsed.status, &parsed.discipline, element) };
    let fixed = pen(obj, parsed.status, name.rsplit('-').next().unwrap_or_default());
    if let (Element::T, Some(color), Some(linetype)) = (element, fixed.color, fixed.linetype) {
        (spec.color, spec.rgb, spec.lineweight, spec.linetype) = (color, color_rgb(color), fixed.lineweight, linetype);
    }
    spec
}

pub fn linetype_pattern(name: &str) -> Option<Vec<f64>> {
    if name.is_empty() || name.eq_ignore_ascii_case("CONTINUOUS") {
        return None;
    }
    let def = LINETYPES.lines().skip(1).find_map(|l| {
        let mut c = l.split('\t');
        if c.next()?.eq_ignore_ascii_case(name) { c.nth(1) } else { None }
    })?;
    parse_pattern(def)
}

pub fn linetype_description(name: &str) -> String {
    let neutral = LINETYPES.lines().skip(1).any(|l| {
        let mut c = l.split('\t');
        c.next().is_some_and(|n| n.eq_ignore_ascii_case(name)) && c.next() == Some("neutral")
    });
    match (neutral, linetype_is_complex(name)) {
        (true, _) => name.to_string(),
        (false, true) => crate::lang::tr_format!("NLCS {name} (vereenvoudigd, zonder symbolen)", "NLCS {name} (simplified, without symbols)"),
        (false, false) => format!("NLCS {name}"),
    }
}

pub fn linetype_is_complex(name: &str) -> bool {
    LINETYPES.lines().skip(1).any(|l| {
        let mut c = l.split('\t');
        c.next().is_some_and(|n| n.eq_ignore_ascii_case(name)) && c.nth(1).is_some_and(|d| d.contains('['))
    })
}

fn parse_pattern(def: &str) -> Option<Vec<f64>> {
    let body = def.trim().strip_prefix("A,").or_else(|| def.trim().strip_prefix("a,"))?;
    let mut plain = String::new();
    let mut depth = 0;
    for ch in body.chars() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    plain.push('S');
                }
            }
            _ if depth == 0 => plain.push(ch),
            _ => {}
        }
    }
    let mut out: Vec<f64> = Vec::new();
    for t in plain.split(',').map(str::trim) {
        if t == "S" {
            if out.last().is_none_or(|v| *v >= 0.0) {
                out.push(-1.0);
            }
            continue;
        }
        let Ok(v) = t.parse::<f64>() else { continue };
        match out.last_mut() {
            Some(last) if *last < 0.0 && v < 0.0 => *last += v,
            _ => out.push(v),
        }
    }
    if out.len() > 1 && out[0] < 0.0 && out.last().is_some_and(|l| *l < 0.0) {
        let first = out.remove(0);
        *out.last_mut().unwrap() += first;
    }
    out.truncate(12);
    let ok = out.len() >= 2 && out.iter().any(|v| *v >= 0.0) && out.iter().any(|v| *v < 0.0);
    ok.then_some(out)
}

pub fn text_class(mm: f64) -> Option<(u8, i16)> {
    let classes = [(1.8, "(T1.8)"), (2.5, "(T2.5)"), (3.0, "(T3.0)"), (3.5, "(T3.5)"), (5.0, "(T5.0)"), (7.0, "(T7.0)")];
    let (_, name) = classes.iter().min_by(|a, b| (a.0 - mm).abs().total_cmp(&(b.0 - mm).abs()))?;
    let obj = object_by_name("ZZ", name)?;
    let st = &obj.styles[Status::B.index()];
    Some((st.color?, (st.lineweight? * 100.0).round() as i16))
}

pub fn bgt_label_object(collection: &str) -> Option<&'static Object> {
    match collection {
        "openbareruimtelabel" => object_by_name("OG", "BEBOUWING_STRAATNAAM"),
        "pand_nummeraanduiding" => object_by_name("OG", "BEBOUWING_HUISNUMMER"),
        _ => None,
    }
}

pub fn bgt_default(collection: &str) -> Option<u32> {
    let object = bgt_object_name(collection)?;
    bgt_rules().iter().filter(|r| r.object == object).min_by_key(|r| r.criteria.len()).map(|r| r.nlcs_object)
}

struct BgtRule {
    object: String,
    criteria: Vec<String>,
    nlcs_object: u32,
    symbol: Option<u32>,
    block: Option<&'static str>,
}

fn bgt_rules() -> &'static Vec<BgtRule> {
    static R: OnceLock<Vec<BgtRule>> = OnceLock::new();
    R.get_or_init(|| {
        BGT.lines()
            .skip(1)
            .filter_map(|line| {
                let c: Vec<&str> = line.split('\t').collect();
                if c.len() < 15 {
                    return None;
                }
                Some(BgtRule {
                    object: c[0].to_uppercase(),
                    criteria: c[1..13].iter().map(|v| norm(v)).filter(|v| !v.is_empty()).collect(),
                    nlcs_object: c[13].parse().ok()?,
                    symbol: c[14].parse().ok().filter(|s: &u32| *s > 0),
                    block: c.get(16).copied().filter(|name| !name.is_empty() && *name != "-"),
                })
            })
            .collect()
    })
}

pub(crate) const BGT_SYMBOLS: &str = "BGT";

pub(crate) fn bgt_block(symbol: u32) -> Option<&'static str> {
    bgt_rules().iter().find(|r| r.symbol == Some(symbol))?.block
}

struct SewerRule {
    network: &'static str,
    kind: String,
    object: u32,
    block: &'static str,
}

fn letters(kind: &str) -> String {
    kind.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

fn sewer_rules() -> &'static [SewerRule] {
    static R: OnceLock<Vec<SewerRule>> = OnceLock::new();
    R.get_or_init(|| {
        GWSW.lines()
            .skip(1)
            .filter_map(|line| {
                let mut c = line.split('\t');
                let (network, kind, object) = (c.next()?, letters(c.next()?), c.next()?.parse().ok()?);
                Some(SewerRule { network, kind, object, block: c.nth(2)? })
            })
            .collect()
    })
}

pub(crate) struct SewerPoint {
    pub(crate) object: &'static Object,
    pub(crate) block: &'static str,
}

pub(crate) fn sewer_point(system: Option<&str>, kind: &str) -> Option<SewerPoint> {
    const NO_SEWER_SYSTEM: &str = "DUIKERSTELSEL";
    let network = match system {
        Some("DRAINAGE") => "DRAINAGESTELSEL",
        Some("PERSLEIDING" | "VACUUMLEIDING") => "PERSLEIDINGSYSTEEM",
        Some("ITR") => "INFILTRATIESTELSEL",
        Some("HWA") => "HEMELWATERSTELSEL",
        Some("DWA") => "VUILWATERSTELSEL",
        Some("GWA") => "GEMENGDSTELSEL",
        _ => NO_SEWER_SYSTEM,
    };
    let kind = letters(kind);
    let rule = sewer_rules().iter().find(|r| r.network == network && r.kind == kind)?;
    Some(SewerPoint { object: object(rule.object)?, block: rule.block })
}

pub(crate) fn sewer_symbol_of(object: &Object) -> Option<&'static str> {
    sewer_rules().iter().find(|r| r.object == object.id).map(|r| r.block)
}

pub(crate) fn bgt_symbol_label(block: &str) -> Option<String> {
    let rule = bgt_rules().iter().find(|r| r.block == Some(block))?;
    Some(humanize(rule.criteria.last().unwrap_or(&rule.object)))
}

pub(crate) fn is_official_symbol(name: &str) -> bool {
    static BLOCKS: OnceLock<std::collections::HashSet<&str>> = OnceLock::new();
    BLOCKS.get_or_init(|| bgt_rules().iter().filter_map(|r| r.block).chain(sewer_rules().iter().map(|r| r.block)).collect()).contains(name)
}

fn norm(v: &str) -> String {
    v.trim().to_lowercase().replace(['-', '_'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn bgt_object_name(collection: &str) -> Option<&'static str> {
    let base = collection.split('_').next().unwrap_or(collection);
    Some(match base {
        "wegdeel" => "WEGDEEL",
        "ondersteunendwegdeel" => "ONDERSTEUNEND WEGDEEL",
        "begroeidterreindeel" => "BEGROEID TERREINDEEL",
        "onbegroeidterreindeel" => "ONBEGROEID TERREINDEEL",
        "waterdeel" => "WATERDEEL",
        "ondersteunendwaterdeel" => "ONDERSTEUNEND WATERDEEL",
        "pand" => "PAND",
        "overigbouwwerk" => "OVERIG BOUWWERK",
        "overbruggingsdeel" => "OVERBRUGGINGSDEEL",
        "tunneldeel" => "TUNNELDEEL",
        "kunstwerkdeel" => "KUNSTWERKDEEL",
        "scheiding" => "SCHEIDING",
        "overigescheiding" => "OVERIGE SCHEIDING",
        "spoor" => "SPOOR",
        "straatmeubilair" => "STRAATMEUBILAIR",
        "paal" => "PAAL",
        "put" => "PUT",
        "kast" => "KAST",
        "bord" => "BORD",
        "mast" => "MAST",
        "sensor" => "SENSOR",
        "bak" => "BAK",
        "weginrichtingselement" => "WEGINRICHTINGSELEMENT",
        "waterinrichtingselement" => "WATERINRICHTINGSELEMENT",
        "vegetatieobject" => "VEGETATIEOBJECT",
        "gebouwinstallatie" => "GEBOUWINSTALLATIE",
        "installatie" => "INSTALLATIE",
        "openbareruimtelabel" => "OPENBARE RUIMTE LABEL",
        "functioneelgebied" => "FUNCTIONEEL GEBIED",
        "ongeclassificeerdobject" => "ONGECLASSIFICEERD OBJECT",
        _ => return None,
    })
}

pub struct BgtRow {
    pub object: String,
    pub values: Vec<(String, String)>,
}

pub fn bgt_rows(nlcs_object: u32) -> Vec<BgtRow> {
    let mut lines = BGT.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
    lines
        .filter_map(|line| {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() < 15 || c[13].parse::<u32>().ok()? != nlcs_object {
                return None;
            }
            let values = (1..13).filter(|&i| !c[i].trim().is_empty()).map(|i| (head[i].to_string(), c[i].trim().to_string())).collect();
            Some(BgtRow { object: c[0].trim().to_uppercase(), values })
        })
        .collect()
}

pub fn bgt_lookup(collection: &str, props: &serde_json::Map<String, serde_json::Value>) -> Option<(u32, Option<u32>)> {
    let object = bgt_object_name(collection)?;
    let values: Vec<String> = props
        .iter()
        .filter(|(k, _)| !k.ends_with("_leeg") && !k.ends_with("_codespace"))
        .filter_map(|(_, v)| v.as_str())
        .map(norm)
        .filter(|v| !v.is_empty())
        .collect();
    bgt_rules()
        .iter()
        .filter(|r| r.object == object && r.criteria.iter().all(|c| values.iter().any(|v| v == c)))
        .max_by_key(|r| r.criteria.len())
        .map(|r| (r.nlcs_object, r.symbol))
}

pub fn klic_object(thema: &str, kind: &str) -> Option<&'static Object> {
    let point = kind == "Appurtenance";
    let casing = crate::gis::imkl::is_container(kind);
    let candidates: &[(&str, &str)] = match (thema, point, casing) {
        ("laagspanning", false, false) => &[("KL", "ET_LS")],
        ("middenspanning", false, false) => &[("KL", "ET_MS")],
        ("hoogspanning", false, false) => &[("KL", "ET_HS")],
        ("landelijkHoogspanningsnet", false, false) => &[("KL", "ET_ZHS"), ("KL", "ET_HS")],
        ("laagspanning" | "middenspanning" | "hoogspanning" | "landelijkHoogspanningsnet", true, _) => &[("KL", "ET_HULPSTUK")],
        ("laagspanning" | "middenspanning" | "hoogspanning" | "landelijkHoogspanningsnet", _, true) => &[("KL", "ET_MANTELBUIS")],
        ("datatransport", false, false) => &[("KL", "DATA_TELECOM"), ("KL", "DATA_ALGEMEEN")],
        ("datatransport", true, _) => &[("KL", "DATA_HULPSTUK")],
        ("datatransport", _, true) => &[("KL", "DATA_MANTELBUIS")],
        ("gasLageDruk", false, false) => &[("KL", "GAS_LD")],
        ("gasHogeDruk", false, false) => &[("KL", "GAS_HD")],
        ("gasLageDruk" | "gasHogeDruk", true, _) => &[("KL", "GAS_HULPSTUK")],
        ("gasLageDruk" | "gasHogeDruk", _, true) => &[("KL", "GAS_MANTELBUIS")],
        ("water", false, false) => &[("KL", "WATER_TRANSPORTLEIDING")],
        ("water", true, _) => &[("KL", "WATER_HULPSTUK")],
        ("water", _, true) => &[("KL", "WATER_MANTELBUIS")],
        ("warmte", false, false) => &[("KL", "WARMTENET_TRANSPORTLEIDING")],
        ("warmte", true, _) => &[("KL", "WARMTENET_HULPSTUK")],
        ("warmte", _, true) => &[("KL", "WARMTENET_MANTELBUIS")],
        ("petrochemie" | "buisleidingGevaarlijkeInhoud", false, false) => &[("KL", "CHEMIE_LEIDING"), ("KL", "OLIE_LEIDING")],
        ("petrochemie" | "buisleidingGevaarlijkeInhoud", true, _) => &[("KL", "CHEMIE_HULPSTUK")],
        ("petrochemie" | "buisleidingGevaarlijkeInhoud", _, true) => &[("KL", "CHEMIE_MANTELBUIS")],
        ("rioolVrijverval", _, true) => &[("RI", "GWA_MANTELBUIS")],
        ("rioolOnderOverOfOnderdruk", _, true) => &[("RI", "PERSLEIDING_MANTELBUIS")],
        ("rioolVrijverval", false, _) => &[("RI", "GWA_RIOOLLEIDING"), ("RI", "GWA")],
        ("rioolOnderOverOfOnderdruk", false, _) => &[("RI", "PERSLEIDING_TRANSPORTLEIDING"), ("RI", "PERSLEIDING")],
        ("rioolVrijverval" | "rioolOnderOverOfOnderdruk", true, _) => &[("RI", "GWA_RIOOLPUT"), ("RI", "OVERIG_LOZEPUT")],
        ("wees", _, _) => &[("KL", "WEESLEIDING")],
        (_, _, true) => &[("KL", "MANTELBUIS")],
        _ => &[("KL", "TRACE")],
    };
    candidates.iter().find_map(|(g, n)| object_by_name(g, n))
}

pub fn imkl_rgb(thema: &str) -> (u8, u8, u8) {
    match thema {
        "datatransport" => (0, 255, 0),
        "gasLageDruk" => (255, 215, 80),
        "gasHogeDruk" => (255, 175, 60),
        "buisleidingGevaarlijkeInhoud" => (255, 127, 0),
        "hoogspanning" | "landelijkHoogspanningsnet" => (255, 0, 0),
        "middenspanning" => (200, 0, 0),
        "laagspanning" => (150, 0, 0),
        "petrochemie" => (182, 74, 0),
        "rioolVrijverval" => (186, 56, 168),
        "rioolOnderOverOfOnderdruk" => (128, 0, 128),
        "warmte" => (0, 128, 128),
        "water" => (0, 0, 255),
        "wees" => (145, 138, 111),
        _ => (111, 92, 16),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_load_and_build_layers() {
        let ls = object_by_name("KL", "ET_LS").expect("ET_LS");
        let l = layer(ls, Status::B, "XX", Element::G);
        assert_eq!(l.name, "B-XX-KL-ET_LS-G");
        assert!(l.lineweight.is_some());
        assert_eq!(color_rgb(1), (255, 0, 0));
        assert_eq!(color_rgb(30), (255, 127, 0));
    }

    #[test]
    fn bgt_mapping_picks_most_specific_rule() {
        let props: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r#"{"functie":"rijbaan lokale weg","fysiek_voorkomen":"open verharding","plus_fysiek_voorkomen":"gebakken klinkers"}"#,
        )
        .unwrap();
        let (id, _) = bgt_lookup("wegdeel", &props).expect("mapping");
        let o = object(id).unwrap();
        assert_eq!(o.group, "VH");
        assert!(o.name.starts_with("OPENVERHARDING"), "{}", o.name);
        let empty = serde_json::Map::new();
        assert_eq!(bgt_lookup("wegdeel", &empty).map(|x| x.0), Some(1620));
    }

    #[test]
    fn imkl_colours_follow_the_pmkl_handreiking() {
        let table = [
            ("datatransport", "00ff00"),
            ("gasLageDruk", "ffd750"),
            ("gasHogeDruk", "ffaf3c"),
            ("buisleidingGevaarlijkeInhoud", "ff7f00"),
            ("landelijkHoogspanningsnet", "ff0000"),
            ("hoogspanning", "ff0000"),
            ("middenspanning", "c80000"),
            ("laagspanning", "960000"),
            ("petrochemie", "b64a00"),
            ("rioolVrijverval", "ba38a8"),
            ("rioolOnderOverOfOnderdruk", "800080"),
            ("warmte", "008080"),
            ("water", "0000ff"),
            ("wees", "918a6f"),
            ("overig", "6f5c10"),
        ];
        for (thema, hex) in table {
            let (r, g, b) = imkl_rgb(thema);
            assert_eq!(format!("{r:02x}{g:02x}{b:02x}"), hex, "{thema}");
        }
    }

    #[test]
    fn klic_themes_map_to_kl_objects() {
        for t in ["laagspanning", "middenspanning", "datatransport", "gasLageDruk", "water", "rioolVrijverval", "rioolOnderOverOfOnderdruk", "warmte"] {
            assert!(klic_object(t, "Elektriciteitskabel").is_some(), "{t}");
            assert!(klic_object(t, "Appurtenance").is_some(), "{t}");
        }
    }

    #[test]
    fn linetype_patterns_simplify_complex_elements() {
        assert_eq!(linetype_pattern("AM-AS-SO"), Some(vec![10.0, -2.0, 2.0, -2.0]));
        assert_eq!(linetype_pattern("CONTINUOUS"), None);
        assert_eq!(linetype_pattern("KL-GAS_HD-SO"), Some(vec![4.0, -2.0, 4.0, -3.0]));
        assert!(linetype_is_complex("KL-GAS_HD-SO"));
        assert!(!linetype_is_complex("AM-AS-SO"));
        let al = layer(object_by_name("AL", "TEKENBLAD_KADER").unwrap(), Status::N, "XX", Element::G);
        assert_eq!(al.lineweight, Some(70));
        assert!(bgt_label_object("openbareruimtelabel").is_some());
        assert!(bgt_label_object("pand_nummeraanduiding").is_some());
        assert!(bgt_default("kunstwerkdeel_lijn").is_some());
        assert_eq!(text_class(2.5), Some((7, 25)));
        assert_eq!(text_class(1.8), Some((10, 18)));
    }

    #[test]
    fn symbol_only_linetypes_get_a_pattern() {
        assert_eq!(linetype_pattern("GW-MAAIVELD-SO"), Some(vec![12.0, -1.0, 12.0]));
        assert_eq!(linetype_pattern("MO-BODEM_CONTOUR_INTERVENTIEWAARDE-SO"), Some(vec![17.25, -14.0, 17.25]));
    }

    #[test]
    fn layer_names_are_parsed() {
        let l = parse_layer("B-XX-VH-GESLOTENVERHARDING_ASFALT-G").unwrap();
        assert_eq!((l.status, l.discipline.as_str(), l.group.as_str(), l.object.as_str(), l.element.as_str()), (Status::B, "XX", "VH", "GESLOTENVERHARDING_ASFALT", "G"));
        assert_eq!(parse_layer("N-WA-GW-WATERGANG-WERK-A").unwrap().object, "WATERGANG-WERK");
        assert!(parse_layer("0").is_err());
        assert!(parse_layer("X-XX-VH-WEG-G").unwrap_err().contains(crate::lang::tr("tekenstatus", "drawing status")));
        assert!(parse_layer("B-QQ-VH-WEG-G").unwrap_err().contains("discipline"));
        let obj = object_by_name("VH", "GESLOTENVERHARDING_ASFALT").unwrap();
        assert!(element_allowed(obj, "G") && element_allowed(obj, "T") && !element_allowed(obj, "Q"));
    }

    #[test]
    fn sheet_layers_by_discipline_or_main_group() {
        for name in ["B-XX-AL-PROFIELBALK-G", "B-XX-AL-TEKENBLAD_TITELBLOK-T", "B-XX-AL-LEGENDA-T", "B-XX-AL-COORDINAATPUNT-G", "B-XX-AL-VERWIJZING_DOORSNEDE-G", "B-XX-AL-ORIENTATIE-S", "N-WE-ZZ-NAP-G"] {
            assert!(parse_layer(name).is_ok(), "{name}");
            assert!(is_sheet_layer(name), "{name}");
        }
        for name in ["B-AL-ZZ-KADER-G", "B-AL-VH-WEG-G", "N-ZZ-VH-WEG-G", "X-AL-FOO-G", "N-XX-AL-LEGENDA", "B-XX-ZZ-HULPLIJN-G", "B-XX-ZZ-CONSTRUCTIELIJN-G", "B-AL-ZZ-GRENS-G"] {
            assert!(is_sheet_layer(name), "{name}");
        }
        let gis = crate::emit::layer_name("GIS", "roads-al-2025");
        assert_eq!(gis, "GIS-ROADS-AL-2025");
        for name in ["B-XX-VH-GESLOTENVERHARDING_ASFALT-G", "N-WE-VH-AL-G", "RANDOM", "0", "AL-ZZ-X", "B-OI-KL-ET_LS-G", gis.as_str(), "GIS-ZZ-AL-X", "OI-AL-ZZ-X", "B-OI-ZZ-GRENS_WERK-G", "B-OI-ZZ-GRENS-A", "B-OI-ZZ-GRENS"] {
            assert!(!is_sheet_layer(name), "{name}");
        }
        for name in ["B-OI-ZZ-GRENS-G", "B-OI-ZZ-GRENS-T", "B-OI-ZZ-DETAIL1-G", "B-OI-ZZ-DETAIL1", "B-XX-ZZ-DETAIL1-G", "B-XX-ZZ-DETAIL3-G", "B-WE-ZZ-DETAIL3-G"] {
            assert!(is_sheet_layer(name), "{name}");
        }
    }

    #[test]
    fn klic_detail_geometry_by_provenance() {
        let klic: BTreeMap<String, String> = [("bron", "KLIC"), ("meldnummer", "24O0001234"), ("soort", "extra_detailinfo")].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let none = BTreeMap::new();
        for layer in ["B-OI-ZZ-DETAIL1-G", "B-XX-ZZ-DETAIL1-G", "B-WE-ZZ-DETAIL1-G"] {
            assert!(is_klic_detail(layer, &klic) && !is_sheet_entity(layer, &klic), "{layer}");
            assert!(!is_klic_detail(layer, &none) && is_sheet_entity(layer, &none), "{layer}");
        }
        assert!(is_sheet_entity("B-WE-ZZ-DETAIL3-G", &none));
        assert!(!is_klic_detail("B-XX-ZZ-DETAIL1-T", &klic) && is_sheet_entity("B-XX-ZZ-DETAIL1-T", &klic));
        let mut ev = klic.clone();
        ev.insert("soort".into(), "eis_voorzorgsmaatregel".into());
        assert!(!is_klic_detail("B-XX-ZZ-DETAIL1-G", &ev));
        assert!(!is_sheet_entity("B-OI-KL-ET_LS-G", &none) && !is_sheet_entity("B-OI-ZZ-GRENS_WERK-G", &klic));
    }
}
