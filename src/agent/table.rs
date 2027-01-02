use serde_json::{json, Value};

use super::{check_text, number, Mode, Text};
use crate::civiel::api::Args;
use crate::gis::pointcloud::AskedEdition;
use crate::lang::{tr, tr_format};

#[derive(Clone, Copy)]
pub enum Ty {
    Text,
    Datum,
    Num,
    Station,
    Int,
    Bool,
    Point,
    Points,
    Coords,
    Nums,
    Colon(usize),
    Pairs,
    Handle,
    Handles,
    Path,
    Assembly,
    Choice(&'static [&'static str]),
    Choices(&'static [&'static str]),
    Targets,
    Soil,
    Params,
}

#[derive(Clone, Copy)]
pub enum Emit {
    Key(&'static str),
    Word,
    Flag(&'static str),
    Switch(&'static str, &'static str),
}

pub struct Arg {
    pub name: &'static str,
    pub emit: Emit,
    pub ty: Ty,
    pub doc: &'static str,
    pub required: bool,
    pub default: Option<&'static str>,
}

pub struct Cmd {
    pub name: &'static str,
    pub doc: &'static str,
    pub args: &'static [Arg],
}

const fn k(name: &'static str, key: &'static str, ty: Ty, doc: &'static str) -> Arg {
    Arg { name, emit: Emit::Key(key), ty, doc, required: false, default: None }
}
const fn w(name: &'static str, ty: Ty, doc: &'static str) -> Arg {
    Arg { name, emit: Emit::Word, ty, doc, required: false, default: None }
}
const fn f(name: &'static str, word: &'static str, doc: &'static str) -> Arg {
    Arg { name, emit: Emit::Flag(word), ty: Ty::Bool, doc, required: false, default: None }
}
const fn sw(name: &'static str, on: &'static str, off: &'static str, doc: &'static str) -> Arg {
    Arg { name, emit: Emit::Switch(on, off), ty: Ty::Bool, doc, required: false, default: None }
}
const fn req(a: Arg) -> Arg {
    Arg { required: true, ..a }
}
const fn or(a: Arg, token: &'static str) -> Arg {
    Arg { default: Some(token), ..a }
}

static ONE_OF: &[(&str, &[&str], &str)] = &[
    ("GIS_INFRA_PLACE", &["at", "path", "connect"], "without them the command waits for clicks in the drawing"),
    ("GIS_SOURCE", &["form", "covering", "stop"], "without them the command opens the panel"),
    ("GIS_Q_SERVER", &["id", "year"], "a server, or a Topotijdreis year"),
    ("CIV_DESIGN_PROFILE", &["line", "pvis"], "the design line or the points of vertical intersection"),
];

pub fn one_of(command: &str) -> Option<(&'static [&'static str], &'static str)> {
    ONE_OF.iter().find(|(c, _, _)| *c == command).map(|(_, a, why)| (*a, *why))
}

impl Ty {
    pub fn label(&self) -> String {
        match self {
            Ty::Text | Ty::Datum => "text".into(),
            Ty::Num => "number".into(),
            Ty::Station => "station (number, or text such as 140R2)".into(),
            Ty::Int => "integer".into(),
            Ty::Bool => "boolean".into(),
            Ty::Point => "point [x, y] or [x, y, z]".into(),
            Ty::Points | Ty::Coords => "points [[x, y], …]".into(),
            Ty::Nums => "numbers".into(),
            Ty::Colon(n) => format!("{n} numbers"),
            Ty::Pairs => "pairs [[a, b], …]".into(),
            Ty::Handle => "handle (hex)".into(),
            Ty::Handles => "handles".into(),
            Ty::Path => "file path".into(),
            Ty::Assembly => "assembly name".into(),
            Ty::Choice(c) => format!("one of {}", c.join(", ")),
            Ty::Choices(c) => format!("some of {}", c.join(", ")),
            Ty::Targets => "object name → handle".into(),
            Ty::Soil => "object unit code → {parameter: number}".into(),
            Ty::Params => "object name → number".into(),
        }
    }

    pub fn schema(&self) -> Value {
        let num = json!({"type": "number"});
        let pt = json!({"type": "array", "items": num, "minItems": 2, "maxItems": 3});
        match self {
            Ty::Text | Ty::Datum | Ty::Path | Ty::Assembly => json!({"type": "string"}),
            Ty::Num => num,
            Ty::Station => json!({"type": ["number", "string"]}),
            Ty::Int => json!({"type": "integer"}),
            Ty::Bool => json!({"type": "boolean"}),
            Ty::Point => pt,
            Ty::Points | Ty::Coords => json!({"type": "array", "items": pt, "minItems": 1}),
            Ty::Nums => json!({"type": "array", "items": num}),
            Ty::Colon(n) => json!({"type": "array", "items": num, "minItems": n, "maxItems": n}),
            Ty::Pairs => json!({"type": "array", "items": {"type": "array", "items": {"type": ["number", "string"]}, "minItems": 2, "maxItems": 2}}),
            Ty::Handle => json!({"type": "string", "pattern": "^(0x)?[0-9A-Fa-f]+$"}),
            Ty::Handles => json!({"type": "array", "items": {"type": "string", "pattern": "^(0x)?[0-9A-Fa-f]+$"}}),
            Ty::Choice(c) => json!({"type": "string", "enum": c}),
            Ty::Choices(c) => json!({"type": "array", "items": {"type": "string", "enum": c}}),
            Ty::Targets => json!({"type": "object", "additionalProperties": {"type": "string"}}),
            Ty::Soil => json!({"type": "object", "additionalProperties": {"type": "object", "additionalProperties": num}}),
            Ty::Params => json!({"type": "object", "additionalProperties": num}),
        }
    }

    pub fn example(&self) -> Value {
        match self {
            Ty::Text | Ty::Datum => json!("…"),
            Ty::Num | Ty::Int | Ty::Station => json!(0),
            Ty::Bool => json!(true),
            Ty::Point => json!([155000, 463000]),
            Ty::Points | Ty::Coords => json!([[155000, 463000], [155100, 463050]]),
            Ty::Nums => json!([1, 2]),
            Ty::Colon(n) => json!(vec![0; *n]),
            Ty::Pairs => json!([[0, 1.5], [100, 2.0]]),
            Ty::Handle => json!("2F1"),
            Ty::Handles => json!(["2F1", "31A"]),
            Ty::Path => json!("bestand.csv"),
            Ty::Assembly => json!("weg"),
            Ty::Choice(c) => json!(c.first().copied().unwrap_or("")),
            Ty::Choices(c) => json!(c.first().map(|x| vec![*x]).unwrap_or_default()),
            Ty::Targets => json!({"rand": "2F1"}),
            Ty::Soil => json!({"Zs": {"phi": 30}}),
            Ty::Params => json!({"width": 2.5}),
        }
    }

    pub fn text(&self, v: &Value, mode: &Mode) -> Result<Text, String> {
        let num = |v: &Value| v.as_f64().ok_or_else(|| format!("{v}: not a number")).and_then(number);
        let arr = |v: &Value| v.as_array().cloned().ok_or_else(|| format!("{v}: not a list"));
        let point = |v: &Value| -> Result<String, String> {
            let p = arr(v)?;
            if !(2..=3).contains(&p.len()) {
                return Err(format!("{v}: a point is [x, y] or [x, y, z]"));
            }
            Ok(p.iter().map(num).collect::<Result<Vec<_>, _>>()?.join(","))
        };
        let scalar = |v: &Value| match v {
            Value::String(s) => check_text(s).and_then(|s| if s.contains([':', ';']) { Err(format!("'{s}': no : or ; here")) } else { Ok(s) }),
            _ => num(v),
        };
        let handle = |v: &Value| -> Result<String, String> {
            let h = v.as_str().ok_or_else(|| format!("{v}: a handle is hexadecimal text"))?.trim();
            let hex = h.trim_start_matches("0x");
            if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("'{h}': not a hexadecimal handle"));
            }
            Ok(hex.to_ascii_uppercase())
        };
        let one = |s: String| -> Result<Text, String> { Ok(Text::One(s)) };
        match self {
            Ty::Text => one(check_text(v.as_str().ok_or_else(|| format!("{v}: not text"))?)?),
            Ty::Datum => {
                let name = v.as_str().ok_or_else(|| format!("{v}: not text"))?;
                if name.trim().is_empty() || name.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
                    return Err("give a height reference without control characters".into());
                }
                one(name.trim().to_owned())
            }
            Ty::Num => one(num(v)?),
            Ty::Station => one(match v {
                Value::String(said) => crate::civiel::stationing::Typed::parse(said).map(|_| said.split_whitespace().collect())?,
                _ => num(v)?,
            }),
            Ty::Int => match v.as_i64() {
                Some(i) => one(i.to_string()),
                None => Err(format!("{v}: not a whole number")),
            },
            Ty::Bool => one(if v.as_bool().ok_or_else(|| format!("{v}: true or false"))? { "ja" } else { "nee" }.into()),
            Ty::Point => one(point(v)?),
            Ty::Points => one(arr(v)?.iter().map(point).collect::<Result<Vec<_>, _>>()?.join(";")),
            Ty::Coords => {
                let a = arr(v)?;
                if a.is_empty() {
                    return Err("give at least one point".into());
                }
                Ok(Text::Words(a.iter().map(point).collect::<Result<Vec<_>, _>>()?))
            }
            Ty::Nums => one(arr(v)?.iter().map(num).collect::<Result<Vec<_>, _>>()?.join(";")),
            Ty::Colon(n) => {
                let a = arr(v)?;
                if a.len() != *n {
                    return Err(format!("{v}: {n} numbers"));
                }
                one(a.iter().map(num).collect::<Result<Vec<_>, _>>()?.join(":"))
            }
            Ty::Pairs => one(
                arr(v)?
                    .iter()
                    .map(|p| {
                        let p = arr(p)?;
                        if p.len() != 2 {
                            return Err(format!("{v}: pairs of two"));
                        }
                        Ok(format!("{}:{}", scalar(&p[0])?, scalar(&p[1])?))
                    })
                    .collect::<Result<Vec<_>, String>>()?
                    .join(";"),
            ),
            Ty::Handle => one(handle(v)?),
            Ty::Handles => one(arr(v)?.iter().map(handle).collect::<Result<Vec<_>, _>>()?.join(";")),
            Ty::Path => one(mode.confine(v.as_str().ok_or_else(|| format!("{v}: a path is text"))?)?),
            Ty::Assembly => {
                let a = check_text(v.as_str().ok_or_else(|| format!("{v}: an assembly name is text"))?)?;
                if mode.managed() && (a.contains(['/', '\\']) || a.trim().to_lowercase().ends_with(".json")) {
                    return Err(crate::lang::tr_format!("profieltype '{a}': in beheerde modus alleen op naam (CIV_ASSEMBLIES geeft de namen)", "assembly '{a}': by name only in managed mode (CIV_ASSEMBLIES lists the names)"));
                }
                one(a)
            }
            Ty::Choice(c) => {
                let s = v.as_str().ok_or_else(|| format!("{v}: one of {}", c.join(", ")))?;
                match c.iter().find(|x| x.eq_ignore_ascii_case(s)) {
                    Some(x) => one(x.to_string()),
                    None => Err(format!("'{s}': one of {}", c.join(", "))),
                }
            }
            Ty::Choices(c) => one(
                arr(v)?
                    .iter()
                    .map(|x| Ty::Choice(c).text(x, mode).map(|t| match t { Text::One(s) => s, _ => unreachable!() }))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(";"),
            ),
            Ty::Targets => {
                let m = v.as_object().ok_or_else(|| format!("{v}: an object name → handle"))?;
                one(m.iter().map(|(n, h)| Ok(format!("{}:{}", scalar(&json!(n))?, handle(h)?))).collect::<Result<Vec<_>, String>>()?.join(";"))
            }
            Ty::Soil => {
                let m = v.as_object().ok_or_else(|| format!("{v}: an object unit code → parameters"))?;
                let units = m
                    .iter()
                    .map(|(code, p)| {
                        let p = p.as_object().ok_or_else(|| format!("{code}: an object parameter → number"))?;
                        let kv = p.iter().map(|(k, x)| Ok(format!("{}={}", scalar(&json!(k))?, num(x)?))).collect::<Result<Vec<_>, String>>()?;
                        Ok(format!("{}:{}", scalar(&json!(code))?, kv.join(",")))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                one(units.join(";"))
            }
            Ty::Params => {
                let m = v.as_object().ok_or_else(|| format!("{v}: an object name → number"))?;
                let pairs = m
                    .iter()
                    .map(|(k, x)| {
                        if k.is_empty() || !k.is_ascii() || !k.replace('_', "").chars().all(|c| c.is_ascii_alphanumeric()) {
                            return Err(format!("'{k}': a parameter name is letters, digits and _"));
                        }
                        if x.is_boolean() {
                            return Err(format!("{k}: a number"));
                        }
                        Ok((k.to_ascii_uppercase(), num(x)?))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Text::Pairs(pairs))
            }
        }
    }
}

impl Arg {
    pub fn schema(&self) -> Value {
        let mut s = self.ty.schema();
        s["description"] = json!(self.doc);
        s
    }
}

fn offered(cmd: &Cmd) -> bool {
    !(cmd.name.starts_with("GIS_FORM_") || crate::things::VERBS.contains(&cmd.name)) || crate::settings::things()
}

pub fn find(name: &str) -> Option<&'static Cmd> {
    COMMANDS.iter().filter(|c| offered(c)).find(|c| c.name.eq_ignore_ascii_case(name))
}

pub fn refuse_an_unlisted_option(verb: &str, line: &str) -> Result<(), String> {
    let Some(cmd) = find(verb).filter(|cmd| cmd.args.is_empty() || cmd.name == "GIS_POINT_CLOUD") else { return Ok(()) };
    let args = Args::of_a_line(line);
    let listed: Vec<&str> = cmd.args.iter().filter_map(|arg| if let Emit::Key(key) = arg.emit { Some(key) } else { None }).collect();
    let mut unlisted: Vec<&str> = args.keys().filter(|key| *key != "ID" && !listed.contains(key)).collect();
    if unlisted.is_empty() {
        return Ok(());
    }
    unlisted.sort_unstable();
    let works = match (cmd.name, args.str("EDITIE")) {
        ("GIS_CONTOURS", Some(edition)) => {
            let edition = AskedEdition::named(Some(edition)).map_or_else(|_| String::new(), |_| format!(" EDITIE={edition}"));
            tr_format!("CIV_TIN BRON=PUNTENWOLK{edition}, en daarna CIV_CONTOURS", "CIV_TIN BRON=PUNTENWOLK{edition}, and then CIV_CONTOURS")
        }
        _ => args.line_with(cmd.name, &[], &unlisted),
    };
    let page = if matches!(cmd.name, "GIS_CONTOURS" | "GIS_SPOT_HEIGHTS") { tr(" De instellingen staan op de AHN-pagina (GIS_AHN).", " Its settings are on the AHN page (GIS_AHN).") } else { "" };
    let unlisted = unlisted.join("=, ");
    Err(tr_format!("{verb} kent {unlisted}= niet.{page} Er is niets gedaan. Geef: {works}", "{verb} does not know {unlisted}=.{page} Nothing was done. Enter: {works}"))
}

pub fn of(prefix: &str) -> impl Iterator<Item = &'static Cmd> + '_ {
    COMMANDS.iter().filter(move |c| c.name.starts_with(prefix) && offered(c))
}

const AXIS: Arg = k("axis", "AS", Ty::Handle, "Handle of the axis (alignment); empty: the selection");
const GROUND: Arg = k("ground", "GROND", Ty::Handle, "Handle of a mesh of the existing ground when several surveys overlap; the selection is then the design");
const ESTIMATE: Arg = k("estimate", "ESTIMATE", Ty::Bool, "true: say how much it would be, for heights and images also how fine, and place nothing. GIS_UPDATE: heights and images only");
const LARGE: Arg = k("large", "LARGE", Ty::Bool, "true fetches a very large request that was held back");
const REPLACES: Arg = k("replaces", "VERVANGT", Ty::Text, "The survey this new existing ground replaces (terrain name or handle; several with ;), or GEEN for the default order");
const ABOVE: Arg = k("above", "BOVEN", Ty::Text, "Put the new existing ground directly above this terrain (name or handle) instead of in the default order");
const BELOW: Arg = k("below", "ONDER", Ty::Text, "Put the new existing ground directly under this terrain (name or handle) instead of in the default order");
const LINE: Arg = k("line", "LIJN", Ty::Handle, "Handle of a line, polyline or feature line; empty: the selection or points");
const POINTS: Arg = k("points", "PUNTEN", Ty::Points, "Corner points instead of a line (project coordinates, in the unit of the project's coordinate system)");
const AT: Arg = k("at", "PLAATS", Ty::Point, "Where to draw the view (drawing position, project coordinates)");
const NAME: Arg = k("name", "NAAM", Ty::Text, "Name");
const SURFACE: Ty = Ty::Choice(&["B", "N"]);
const STATUS: Arg = k("status", "STATUS", Ty::Choice(&["B", "N", "T", "V"]), "NLCS drawing status: B existing, N new, T temporary, V removed");
const STYLE: Ty = Ty::Choice(&["mooi", "maquette", "realistisch", "nlcs"]);
const BRO: Ty = Ty::Choice(&["alles", "sonderingen", "boringen"]);

const SOIL_LAYERS: Arg = k("layers", "LAGEN", Ty::Pairs, "Horizontal layers [[top m NAP, unit code], …] from high to low (codes: CIV_SOIL_UNITS, for slope stability also a name of your own with g, gsat, c and phi in overrides); empty: soil model or BRO");
const SOIL_BASE: Arg = k("base", "BASIS", Ty::Num, "Bottom of the given layers (m NAP)");
const SOIL_MODEL: Arg = k("model", "MODEL", Ty::Text, "Name of a soil model kept by CIV_SOIL_PROFILE; empty: the nearest, else the BRO");
const SOIL_OVERRIDES: Arg = k("overrides", "GROND", Ty::Soil, "Per unit code: g, gsat, c, phi, cp, cs, cppre, cspre, cr, rr, ca, cc and e0 (always together), cv (m²/s), pop (kPa)");
const SOIL_SOURCE: Arg = k("source", "BRON", BRO, "BRO data to use");
const SOIL_RADIUS: Arg = k("radius", "STRAAL", Ty::Num, "BRO search distance from the line or area (m), default 50");
const SOIL_MIN: Arg = k("min_layer", "MINLAAG", Ty::Num, "Thinnest layer kept (m), default 0.3");

const CORRIDOR_ARGS: &[Arg] = &[
    AXIS,
    k("assembly", "SJABLOON", Ty::Choice(&["weg", "fietspad", "snelweg", "dijk"]), "Preset assembly; for any assembly (own JSON) use assembly_name"),
    k("assembly_name", "PROFIELTYPE", Ty::Assembly, "Any assembly by name (CIV_ASSEMBLIES lists them); without it a corridor that already lies there is drawn again with the arguments it had"),
    k("from_station", "VAN", Ty::Station, "Start station (m), e.g. a junction's mouth; 140R2 where a station exists twice"),
    k("to_station", "TOT", Ty::Station, "End station (m)"),
    k("targets", "DOELEN", Ty::Targets, "Named lines for width or level targets: name → handle"),
    k("level", "NIVEAU", Ty::Num, "A fixed level (m) instead of the design profile"),
    k("above_ground", "BOVEN", Ty::Num, "Height above the ground (m) instead of the design profile"),
    k("lane_width", "RIJSTROOK", Ty::Num, "Lane width (m)"),
    k("shoulder_width", "BERM", Ty::Num, "Shoulder width (m)"),
    k("cross_slope_pct", "HELLING", Ty::Num, "Cross slope (%)"),
    k("shoulder_slope_pct", "BERMHELLING", Ty::Num, "Shoulder slope (%)"),
    k("fill_slope", "TALUD", Ty::Num, "Fill slope 1:n"),
    k("cut_slope", "INGRAVING", Ty::Num, "Cut slope 1:n"),
    k("crest_half_width", "KRUIN", Ty::Num, "Dike crest half width (m)"),
    k("superelevation_pct", "VERKANTING", Ty::Num, "Superelevation in curves (%)"),
    k("reach", "REIKWIJDTE", Ty::Num, "How far the daylight searches for the ground (m)"),
    k("frequency", "FREQUENTIE", Ty::Num, "A section every … m"),
    k("sections", "DWARSPROFIELEN", Ty::Bool, "Also draw section views, placed beside the drawing"),
    k("sections_at", "DWARSPROFIELEN", Ty::Point, "Also draw section views, at this point (instead of sections)"),
];

const SOIL_PROFILE_ARGS: &[Arg] = &[LINE, SOIL_SOURCE, SOIL_RADIUS, k("max", "MAX", Ty::Int, "Most BRO columns"), SOIL_MIN, NAME, SOIL_OVERRIDES, AT];

const SLOPE_STABILITY_ARGS: &[Arg] = &[
    LINE,
    AXIS,
    k("station", "STATION", Ty::Station, "Station on the axis for a section square to it"),
    k("left", "LINKS", Ty::Num, "Section width left (m)"),
    k("right", "RECHTS", Ty::Num, "Section width right (m)"),
    k("phreatic", "FREATISCH", Ty::Num, "Phreatic level (m NAP); default the lowest ground of the section"),
    k("phreatic_points", "FREATISCH", Ty::Pairs, "Phreatic line [[x along the section, level], …] instead of one level"),
    k("load", "BELASTING", Ty::Colon(3), "Surcharge strip [kPa, from x, to x]"),
    k("method", "METHODE", Ty::Choice(&["bishop", "fellenius"]), "Bishop simplified (default) or the ordinary method of slices"),
    k("surface", "OPPERVLAK", Ty::Choice(&["AUTO", "B", "N"]), "Surface of the section"),
    k("min_depth", "MINDIEPTE", Ty::Num, "Shallowest slip circle (m)"),
    k("extend", "VERLENG", Ty::Colon(2), "Metres to lengthen the section [at the start, at the end], 0 to 500 each"),
    k("estimated", "SCHATTING", Ty::Text, "Names of layers whose values are estimates still to be checked, with ; between them; the drawn section marks them"),
    NAME,
    AT,
    SOIL_LAYERS,
    SOIL_BASE,
    SOIL_MODEL,
    SOIL_OVERRIDES,
    SOIL_SOURCE,
    SOIL_RADIUS,
];

const SETTLEMENT_ARGS: &[Arg] = &[
    k("area", "GEBIED", Ty::Points, "Polygon of the fill (with height)"),
    k("height", "HOOGTE", Ty::Num, "Fill height (m) over the area"),
    k("design", "ONTWERP", Ty::Bool, "The design surface (N) above the existing ground as the fill"),
    k("gamma", "GAMMA", Ty::Num, "Unit weight of the fill (kN/m³), default 18"),
    k("years", "TIJD", Ty::Num, "Time for consolidation (years), default 30"),
    k("cell", "CEL", Ty::Num, "Grid cell (m)"),
    k("point", "PUNT", Ty::Point, "Point for the settlement–time graph"),
    k("method", "METHODE", Ty::Choice(&["koppejan", "terzaghi"]), "Compression model"),
    k("phreatic", "FREATISCH", Ty::Num, "Phreatic level (m NAP)"),
    k("groundwater_depth", "GRONDWATER", Ty::Num, "Phreatic level below the existing ground (m), default 1"),
    k("margin", "MARGE", Ty::Num, "Margin around the fill (m)"),
    k("bands", "BANDEN", Ty::Int, "Colour bands of the map"),
    SOIL_LAYERS,
    SOIL_BASE,
    SOIL_MODEL,
    SOIL_OVERRIDES,
    SOIL_SOURCE,
    SOIL_RADIUS,
];

const LISTED_KINDS: Arg = k("kinds", "KINDS", Ty::Text, "Only these kinds of things, names from GIS_FORM_KINDS with ; between them; default all");

const FEATURE_LINE: Arg = k("line", "KANTLIJN", Ty::Handle, "Handle of the feature line; empty: the selection");

const FILE_CRS: Arg = w("crs", Ty::Text, "EPSG:code of the file, when what the file states is missing or wrong; the project's own code takes the numbers as they stand");
const MOVED_INTO: Arg = k("moved_into", "STELSEL", Ty::Text, "EPSG:code of the project: confirms that parts moved after a LandXML import now lie in it, so the file states it; only for moved parts");
const EXPORT_FILE: Arg = k("path", "BESTAND", Ty::Path, "Output file; empty: beside the drawing");

pub static COMMANDS: &[Cmd] = &[
    Cmd {
        name: "GIS_SITE",
        doc: "Set the project location and import area: a centre in RD (rd=true, x and y in metres) or WGS84 (x = longitude, y = latitude), width and height in m. Every import works in this area.",
        args: &[
            f("rd", "RD", "x and y are RD New (EPSG:28992) metres; otherwise longitude and latitude"),
            req(w("x", Ty::Num, "RD x, or longitude")),
            req(w("y", Ty::Num, "RD y, or latitude")),
            w("width", Ty::Num, "Width of the area (m), default 300"),
            w("height", Ty::Num, "Height of the area (m), default 250, or the width when that is given"),
            w("crs", Ty::Text, "Project CRS as EPSG:code; with rd=true the default is RD New, and x and y are converted when another CRS is given"),
            sw("relative", "RELATIEF", "ABSOLUUT", "true: the centre becomes 0,0 in the drawing; false: CRS coordinates. Empty: a new location uses CRS coordinates, a location already set keeps its choice"),
            w("name", Ty::Text, "Name of the location (title block): words after the numbers, so no word may read as a number, an EPSG code, RELATIEF or ABSOLUUT"),
        ],
    },
    Cmd {
        name: "GIS_FORM_KINDS",
        doc: "What a source form can say: the kinds of things with their properties, units and terms, the subjects, statuses, techniques, how evidence is written, and the steps from address to saved form. KIND=image gives a complete picture form for an aerial photo or map. KIND=new gives a filled-in example of a kind of your own, with every key explained.",
        args: &[k("kind", "KIND", Ty::Text, "image for pictures, new for a kind of your own or the name of a listed kind")],
    },
    Cmd {
        name: "GIS_FORM_FIND",
        doc: "What a web address is: a service with its layers and how many objects each has in the project area, or a data portal or dataset page with its datasets and the addresses this program can read. The first step of a new source.",
        args: &[req(k("address", "ADDRESS", Ty::Text, "Address of a service, a layer, a data portal or a dataset page, or the whole path of a file of your own")), k("search", "SEARCH", Ty::Text, "Words to look for: datasets of a portal, or layers of a service whose name or title contains them")],
    },
    Cmd {
        name: "GIS_FORM_DRAFT",
        doc: "Write a new form for one layer, one file or one catalogue of files: technique, layer, how the files are found, proposed meaning with the supplier's own words as evidence, a sample, and open questions. Answers the file to edit, the fields with their descriptions and sample values, and the layer's links.",
        args: &[
            req(k("address", "ADDRESS", Ty::Text, "Address, as GIS_FORM_FIND recognised it, or the whole path of a file of your own")),
            k("layer", "LAYER", Ty::Text, "Layer, as GIS_FORM_FIND names it; not needed when the address has only one"),
            k("dataset", "DATASET", Ty::Text, "Page of the dataset at its portal, for its title, owner and terms; not needed when the address itself lies on the portal"),
            k("crs", "CRS", Ty::Text, "EPSG:code for a file with no coordinate system, or the system to request for WMS or WMTS"),
            k("kind", "KIND", Ty::Text, "Kind of thing from GIS_FORM_KINDS or your own kind file. For pictures and heights leave empty or choose aerial, map or heights."),
            k("style", "STYLE", Ty::Text, "Name of a WMS or WMTS style"),
            k("matrix_set", "MATRIX_SET", Ty::Text, "Name of a WMTS tile matrix set"),
            k("max_zoom", "MAX_ZOOM", Ty::Num, "Highest zoom level of an XYZ or TMS source"),
            k("by", "BY", Ty::Text, "Leave out for personal use. Give the author only when preparing a separate form for independent checking."),
            k("form", "FORM", Ty::Text, "Id of the new form; default from the layer's title"),
            k("area", "AREA", Ty::Text, "Sample area minx,miny,maxx,maxy[,EPSG:code]; default the project area, else a small area in the middle of the layer"),
        ],
    },
    Cmd {
        name: "GIS_FORM_PAGE",
        doc: "The text and links of a supplier's web page, to quote as evidence (page <url>).",
        args: &[req(k("url", "URL", Ty::Text, "Address of the page")), k("from", "FROM", Ty::Int, "Character to start at, for a long page; the answer says where the next part starts")],
    },
    Cmd {
        name: "GIS_FORM_TERMS",
        doc: "The owner's terms behind a form's layer, before any row: the portal item's licence and description with the address to cite, and the licence documents linked. Fetches no data.",
        args: &[req(k("form", "FORM", Ty::Text, "Id of an own source, or the path of a form file"))],
    },
    Cmd {
        name: "GIS_FORM_CHECK",
        doc: "Check a form as somebody who did not fill it in: every piece of evidence is read again where it says it stands, the sample is fetched and read, and every expected value compared. A passed check is written into the form, with the revisions of the kinds it was checked with. All faults come at once.",
        args: &[req(k("form", "FORM", Ty::Text, "Id of an own source, or the path of a form file")), req(k("by", "BY", Ty::Text, "Who checks; not who filled it in")), k("values", "VALUES", Ty::Text, "Path of a file with the expected values, outside the git folder; only for a form whose expected values have no equals")],
    },
    Cmd {
        name: "GIS_FORM_SAVE",
        doc: "Save a personal form with its questions answered, or a checked form unchanged since its check, to the own sources. From then on the Sources panel offers it to be placed. The kinds of its own come along.",
        args: &[req(k("form", "FORM", Ty::Text, "Id of an own source, or the path of a form file")), k("confirm_units", "CONFIRM_UNITS", Ty::Text, "yes to keep units that disagree with the supplier’s field names after checking them")],
    },
    Cmd {
        name: "GIS_FORM_FILE",
        doc: "Say where a file of your own stands that a form reads by its name. Kept on this computer only: neither the form nor the drawing holds the path. Needed when the file was moved, or when a form or a drawing came from another computer and the file does not lie beside the form.",
        args: &[req(k("form", "FORM", Ty::Text, "Id of a source, also one that only stands in the drawing, or the path of a form file")), req(k("file", "FILE", Ty::Text, "Whole path of the file"))],
    },
    Cmd {
        name: "GIS_FORM_LIST",
        doc: "The own sources and the ones that ship with the program: id, name, subject, coverage, who filled each in and who checked it, open questions, file.",
        args: &[],
    },
    Cmd {
        name: "GIS_SOURCE",
        doc: "Place a source in the drawing by its form, objects, heights, an image or a point cloud, or list which heights and images cover the project area (covering). The project location must be set. The answer says how many were placed, left out or refused and why.",
        args: &[
            f("covering", "COVERING", "true: place nothing, list the heights and images that cover the project area"),
            f("stop", "STOP", "true: cancel the source that is being placed"),
            k("form", "FORM", Ty::Text, "Id of a source from GIS_FORM_LIST, or the path of a form file"),
            k("layer", "LAYER", Ty::Text, "Only these layers of the form, with ; between them; default every layer with a meaning"),
            k("area", "AREA", Ty::Text, "Area minx,miny,maxx,maxy[,EPSG:code]; without a code in the drawing's coordinate system; default the project area. Images: cuts the image to that part of the project area"),
            k("incomplete", "INCOMPLETE", Ty::Bool, "Objects: true places a delivery that is not complete, marked as such"),
            k("again", "AGAIN", Ty::Bool, "Objects: true places what is already there a second time"),
            k("datum", "DATUM", Ty::Text, "Objects: vertical datum of the project as EPSG:code"),
            k("resolution", "RESOLUTION", Ty::Num, "Heights, images and point clouds: metres per height point, pixel or point; 0 is every point of a cloud; default fitted to the area"),
            ESTIMATE,
            LARGE,
            k("alternative", "ALTERNATIVE", Ty::Text, "Images: name of another layer the form offers, such as another year"),
            k("classes", "CLASSES", Ty::Text, "Point clouds: only these kinds of points, with , between them: ground, building, water, vegetation, structure, road, rail, power_line, unclassified, noise, other; default all the source sorts except noise"),
            k("colour", "COLOUR", Ty::Choice(&["class", "height", "rgb"]), "Point clouds: colour by kind, by height or as the supplier photographed them; default to suit the source"),
            k("fade", "FADE", Ty::Int, "Images: fade in percent, 0 to 90"),
            k("legend", "LEGEND", Ty::Bool, "Maps: true places the supplier's legend beside the map; an aerial photo has none"),
            REPLACES,
            ABOVE,
            BELOW,
        ],
    },
    Cmd {
        name: "GIS_UPDATE",
        doc: "Look what changed at the supplier since the objects were placed; with take, bring those changes into the drawing. Look first: take works on the last look.",
        args: &[
            k("form", "FORM", Ty::Text, "Only this source; with take: only what the last look showed of it"),
            k("area", "AREA", Ty::Text, "Area minx,miny,maxx,maxy[,EPSG:code]; default the area each source was placed in"),
            k("to_the_site", "TO_THE_SITE", Ty::Bool, "true: also look in the project area as it is now; an object that was cut at the old edge grows along"),
            k("take", "TAKE", Ty::Text, "all, new, changed, gone, measured (objects of which only the measured values are new), shape, kind:<kind>, property:<name> or the key of one object as the look gives it, several with ;"),
            k("choose", "CHOOSE", Ty::Text, "Where the source now says something else than your own value, yours stays: source takes the source's everywhere, <key>:<property> only there; several with ;"),
            k("let_go", "LET_GO", Ty::Bool, "true: drop corrections that the source now says itself"),
            k("reference", "REFERENCE", Ty::Choice(&["new"]), "new: also when the source now gives its heights relative to another reference than the objects in the drawing; then take all"),
            k("gone", "GONE", Ty::Choice(&["remove"]), "remove: also remove objects with own work that the supplier no longer has"),
            k("resolution", "RESOLUTION", Ty::Num, "Heights, images and point clouds: fetch them again at this size, metres per height point, pixel or point; default as they were placed"),
            ESTIMATE,
            LARGE,
        ],
    },
    Cmd {
        name: "GIS_THINGS_INSPECT",
        doc: "The placed objects as data: kind, source, status, every property with where it comes from, and their entities. A property that is a number comes with its unit, and GIS_THING takes it in that same unit. A number without a unit is as the drawing stores it, in SI: metres, m², radians, m³/s.",
        args: &[k("detail", "DETAIL", Ty::Choice(&["all", "counts"]), "counts: only how many of each, without the objects")],
    },
    Cmd {
        name: "GIS_THINGS_SECTION",
        doc: "Draw a section through the placed objects along a cut line, below the map; it follows the objects.",
        args: &[
            req(k("line", "LINE", Ty::Points, "The cut line (project coordinates)")),
            k("name", "NAME", Ty::Text, "Name of the section"),
            k("width", "WIDTH", Ty::Num, "Width of the strip looked at (m), default 2"),
            LISTED_KINDS,
            k("scale", "SCALE", Ty::Num, "Plot scale 1:scale, default 200"),
            k("at", "AT", Ty::Point, "Where to draw it (project coordinates); default below the map"),
            k("datum", "DATUM", Ty::Text, "Vertical datum of the section as EPSG:code"),
        ],
    },
    Cmd {
        name: "GIS_THINGS_QUANTITIES",
        doc: "Draw a quantity table of the placed objects; it follows the objects.",
        args: &[LISTED_KINDS, k("at", "AT", Ty::Point, "Where to draw it (project coordinates)"), k("scale", "SCALE", Ty::Num, "Plot scale 1:scale"), k("csv", "CSV", Ty::Path, "Also write the quantities to this CSV file")],
    },
    Cmd {
        name: "GIS_THINGS_VIEW",
        doc: "Redraw the sections and quantity tables, freeze one so that it no longer follows the objects, or set the plot scale of the drawing: names, symbols and hatching of all objects are then drawn for that scale.",
        args: &[k("view", "VIEW", Ty::Text, "Name of the view; default all"), k("frozen", "FROZEN", Ty::Bool, "true: freeze the named view; false: let it follow again"), k("scale", "SCALE", Ty::Num, "Plot scale of the drawing, 1:scale, such as 50000; a new drawing has 500")],
    },
    Cmd {
        name: "GIS_THING",
        doc: "Show one placed object with its history, or change it: give one of property with value, status, source (back to what the supplier said) or back (to an earlier change).",
        args: &[
            k("things", "THINGS", Ty::Text, "Object ids from GIS_THINGS_INSPECT, several with ;; empty: the selection"),
            k("property", "PROPERTY", Ty::Text, "Property to set"),
            k("value", "VALUE", Ty::Text, "Its value: a length or level in metres and an area in m², whatever the unit of the drawing; an angle in degrees, counter-clockwise from east; a flow in m³/h"),
            k("status", "STATUS", Ty::Text, "Status to set, from GIS_FORM_KINDS"),
            k("source", "SOURCE", Ty::Text, "Property to give back to the supplier's value"),
            k("back", "BACK", Ty::Int, "Number of an earlier change to return to"),
            k("layer", "LAYER", Ty::Choice(&["design", "correction"]), "design: what will be made; correction: the supplier was wrong. Default design"),
        ],
    },
    Cmd {
        name: "GIS_CHANGES",
        doc: "The questions open about changed objects, or the answer to one of them.",
        args: &[k("question", "QUESTION", Ty::Text, "Question to answer, as the list names it"), k("answer", "ANSWER", Ty::Text, "One of the answers the list gives"), k("things", "THINGS", Ty::Text, "Only for these object ids, several with ;")],
    },
    Cmd { name: "GIS_Q_BGT", doc: "Import the BGT (Dutch large-scale topography) of the project area on NLCS layers.", args: &[] },
    Cmd { name: "GIS_Q_BRK", doc: "Import the BRK cadastral parcels of the project area.", args: &[] },
    Cmd { name: "GIS_Q_AERIAL", doc: "Import the PDOK aerial photo of the project area as an image.", args: &[] },
    Cmd { name: "GIS_Q_CADASTRE", doc: "Import the cadastral map of the project area as an image.", args: &[] },
    Cmd { name: "GIS_Q_AHN", doc: "Import the AHN elevation map of the project area as an image.", args: &[] },
    Cmd { name: "GIS_Q_BAG", doc: "Import the BAG buildings of the project area.", args: &[] },
    Cmd { name: "GIS_Q_PARCELS", doc: "Import the parcels of the project area.", args: &[] },
    Cmd { name: "GIS_Q_NWB", doc: "Import the NWB road network of the project area.", args: &[] },
    Cmd { name: "GIS_Q_HECTO", doc: "Import the hectometre markers of the project area.", args: &[] },
    Cmd { name: "GIS_Q_RAIL", doc: "Import the railway (spoor) of the project area.", args: &[] },
    Cmd { name: "GIS_Q_OSM", doc: "Import OpenStreetMap vectors of the project area.", args: &[] },
    Cmd { name: "GIS_Q_OSM_MAP", doc: "Import the OpenStreetMap map of the project area as an image.", args: &[] },
    Cmd { name: "GIS_Q_SATELLITE", doc: "Import a satellite image of the project area.", args: &[] },
    Cmd { name: "GIS_SHEET", doc: "Make or update the drawing sheet (tekenblad) of the project area: a layout with a window on the map, a legend and a title block.", args: &[w("subject", Ty::Text, "Subject in the title block")] },
    Cmd { name: "GIS_CONTOURS", doc: "Contour lines from AHN in the project area.", args: &[] },
    Cmd { name: "GIS_SPOT_HEIGHTS", doc: "Spot heights from AHN in the project area.", args: &[] },
    Cmd { name: "GIS_POINT_CLOUD", doc: "The AHN point cloud of the project area. By default, skips points marked as noise (7 and 18).", args: &[k("classes", "KLASSEN", Ty::Text, "Class numbers such as 2;9 or ALL for all classes"), k("edition", "EDITIE", Ty::Choice(&["NIEUWSTE", "AHN5", "AHN4"]), "AHN5 or AHN4: only this edition, or stop. NIEUWSTE: the newest available, named in the answer. Empty: the choice on the AHN page, at first NIEUWSTE")] },
    Cmd {
        name: "GIS_Q_CPT",
        doc: "The BRO CPTs and boreholes of the project area as plan symbols with their BRO id (no measurements fetched).",
        args: &[k("source", "BRON", BRO, "Which BRO data")],
    },
    Cmd {
        name: "GIS_Q_SERVER",
        doc: "Import any map server of the catalogue by id (PDOK, 600 worldwide services, HisGIS, Topotijdreis, the user's own): tile/WMS as image, WFS as vectors. year gives Topotijdreis of that year (1815–2014).",
        args: &[w("id", Ty::Text, "Server id from the catalogue (GIS_SERVICES)"), k("layer", "LAAG", Ty::Text, "Layer"), k("resolution", "RES", Ty::Num, "Resolution (m per pixel)"), k("year", "JAAR", Ty::Int, "Topotijdreis year, 1815–2014")],
    },
    Cmd {
        name: "GIS_SERVICES",
        doc: "Search the catalogue of about 620 public WMS, WFS and XYZ tile services in 50+ countries (cadastral parcels, aerial photos, elevation, geology, zoning, buildings …). Returns id, type, name, provider, country, coverage, category, url, default layer, CRS, licence and bbox per service.",
        args: &[
            k("query", "ZOEK", Ty::Text, "Free text in Dutch or English, e.g. 'cadastral parcels Bavaria', 'luchtfoto'"),
            k("category", "CATEGORIE", Ty::Choice(&["cadastre", "aerial", "elevation", "subsurface", "zoning", "buildings", "buildings3d", "basemap", "environment", "roads", "protected", "water", "rail", "landcover", "admin", "structures", "utilities"]), "Category"),
            k("type", "TYPE", Ty::Choice(&["WMS", "WFS", "XYZ"]), "Service type"),
            k("country", "COUNTRY", Ty::Text, "ISO country codes separated by ;, e.g. US;GLOBAL"),
            f("here", "HIER", "Only services covering the project location"),
            k("lon", "LON", Ty::Num, "Only services covering this longitude (with lat)"),
            k("lat", "LAT", Ty::Num, "Latitude (with lon)"),
            or(k("limit", "LIMIET", Ty::Int, "Most results, default 50"), "LIMIET=50"),
        ],
    },
    Cmd {
        name: "GIS_SERVICE_LOAD",
        doc: "Load one layer of a catalogue service (id from GIS_SERVICES) into the project area: WMS and tiles as images, WFS as features with attributes, reprojected to the project CRS.",
        args: &[req(k("service", "DIENST", Ty::Text, "Service id")), k("layer", "LAAG", Ty::Text, "Layer; default the preset layer"), k("resolution", "RESOLUTIE", Ty::Num, "Resolution"), k("limit", "LIMIET", Ty::Int, "Most features")],
    },
    Cmd {
        name: "GIS_PLAN_SEARCH",
        doc: "Find legacy IMRO/TAM zoning plans at an RD point or the project location. Needs OPENINFRA_RP_API_KEY in the plugin process; never pass a key as an argument. Returns plan ids, status and dates.",
        args: &[k("x", "X", Ty::Num, "RD x (with y)"), k("y", "Y", Ty::Num, "RD y (with x)")],
    },
    Cmd {
        name: "GIS_PLAN_IMPORT",
        doc: "Download a legacy IMRO/TAM plan (id from GIS_PLAN_SEARCH) as editable styled geometry. Needs OPENINFRA_RP_API_KEY and a project location.",
        args: &[req(k("plan", "PLAN", Ty::Text, "Plan id"))],
    },
    Cmd { name: "GIS_PLAN_GML", doc: "Import a local IMRO GML file with planning styles and source metadata; no API key needed.", args: &[req(w("path", Ty::Path, "IMRO GML file")), FILE_CRS] },
    Cmd { name: "GIS_NLCS_REPORT", doc: "NLCS 5.0.2 check of the drawing, with a report beside the drawing.", args: &[] },
    Cmd { name: "GIS_NLCS_REPAIR", doc: "NLCS 5.0.2 check of the drawing that also sets layer styles and ByLayer.", args: &[] },
    Cmd { name: "GIS_QUANTITIES_CSV", doc: "Quantities as CSV beside the drawing: objects from a source by number, length or area as their kind says, other linework per layer; in the unit of the project.", args: &[] },
    Cmd {
        name: "GIS_PROPERTY",
        doc: "Ask the objects of the drawing by a property they carry (3D BAG buildings, BGT, placed objects and other imported data): which ones, how many, how much together; then select, colour or label them, or draw a table. Without property: every property there is, with its unit and for how many objects it is known. What is not known is counted apart, never as 0. Colour also puts a legend in the drawing; uncolour takes both back, unlabel takes the labels away, window opens the window with this property.",
        args: &[
            k("property", "PROPERTY", Ty::Text, "Name or key of the property, for example Height, Homes, bouwjaar"),
            k("group", "GROUP", Ty::Text, "Only this kind of object, as the answer without property names it"),
            k("min", "MIN", Ty::Num, "Only this much or more, in the unit of the property"),
            k("max", "MAX", Ty::Num, "Only this much or less"),
            k("is", "IS", Ty::Text, "Only these values, several with ;"),
            k("do", "DO", Ty::Choice(&["tell", "select", "colour", "uncolour", "label", "unlabel", "table", "window"]), "Default tell: only the answer"),
            k("at", "AT", Ty::Point, "Top left corner of the table (project coordinates); default below the project area, or where that table stands"),
            f("selection", "SELECTIE", "Only among what is selected"),
        ],
    },
    Cmd {
        name: "GIS_BGT_MUTATION",
        doc: "The NLCS design as a BGT mutation (IMGeo-GML 2.1.1) with a report, beside the drawing. Layers N become plan topography (as_built: built), R built (changed when it carries a BGT lokaal_id), V ends the BGT object; ambiguous objects are listed in the report, not exported.",
        args: &[k("bronhouder", "BRONHOUDER", Ty::Text, "BGT source holder code"), f("as_built", "GEREALISEERD", "Layers N as built instead of plan"), f("selection", "SELECTIE", "Only the selection")],
    },
    Cmd {
        name: "GIS_INFRA_CATALOG",
        doc: "Search the NLCS 5.0.2 infrastructure library; returns items with parameters, connectors, material variants and source conflicts.",
        args: &[k("query", "QUERY", Ty::Text, "Words to search"), k("category", "CATEGORY", Ty::Text, "Category")],
    },
    Cmd {
        name: "GIS_INFRA_PLACE",
        doc: "Place a parametric infrastructure item at a point or along a path, or attach it to a connector of an existing instance. Coordinates in the unit of the project's coordinate system (metres in RD), sizes and heights in metres, rotation in degrees. Items with a source conflict need confirm and explicit design parameters. Returns instance, handles, ports and warnings. Attach example: {\"item\": \"opsluitband-150x250\", \"instance\": \"band-2\", \"connect\": \"band-1\", \"port\": \"out\", \"own\": \"in\"}.",
        args: &[
            req(k("item", "ITEM", Ty::Text, "Item from GIS_INFRA_CATALOG")),
            k("at", "AT", Ty::Point, "Insertion point"),
            k("path", "PATH", Ty::Points, "Path for a linear item"),
            k("rotation", "ROTATION", Ty::Num, "Rotation (degrees)"),
            k("scale", "SCALE", Ty::Num, "Scale"),
            STATUS,
            k("discipline", "DISCIPLINE", Ty::Text, "Discipline"),
            k("instance", "INSTANCE", Ty::Text, "Id of the new instance (unique in the drawing); default a generated id"),
            k("connect", "CONNECT", Ty::Text, "Id of the existing instance to attach to"),
            k("port", "PORT", Ty::Text, "Connector of that existing instance, default out"),
            k("own", "OWN", Ty::Text, "Connector of the new item that joins it, default in"),
            k("confirm", "CONFIRM", Ty::Bool, "Accept a source conflict"),
            k("parallel", "PARALLEL", Ty::Bool, "Place an additional instance of the same item on this path"),
            k("parameters", "", Ty::Params, "Numeric parameters with the keys of the catalogue"),
        ],
    },
    Cmd { name: "GIS_INFRA_INSPECT", doc: "Read saved infrastructure instances, parameters, connector positions and warnings from the active drawing.", args: &[k("instance", "INSTANCE", Ty::Text, "One instance")] },
    Cmd {
        name: "GIS_INFRA_UPDATE",
        doc: "Regenerate a saved infrastructure instance and its connections at once; invalid or incompatible edits leave the drawing unchanged.",
        args: &[req(k("instance", "INSTANCE", Ty::Text, "Instance")), k("path", "PATH", Ty::Points, "New path"), k("parameters", "", Ty::Params, "Numeric parameters")],
    },
    Cmd { name: "CIV_INFO", doc: "The civil model of the drawing: alignments, profiles, corridors and terrains with their handles.", args: &[] },
    Cmd {
        name: "CIV_HEIGHT_REFERENCE",
        doc: "Declare the vertical datum on selected survey points or complete terrains with their boundaries. No elevation conversion. Confirm a correction with the previous name.",
        args: &[req(k("datum", "DATUM", Ty::Datum, "Verified vertical datum")), k("previous", "VAN", Ty::Datum, "Expected current name when correcting a declaration"), k("unlock", "ONTGRENDEL", Ty::Bool, "Temporarily unlock affected layers for this edit (default false)")],
    },
    Cmd { name: "CIV_IFC", doc: "Export the drawing as IFC 4.3 (IFC4X3_ADD2), beside it as <drawing>_IFC4X3.ifc or to path: every object becomes its IFC class from its NLCS layer and object data, axes become IfcAlignments, georeferenced from the project location. Answers with the counts per IFC class.", args: &[EXPORT_FILE, f("selection", "SELECTIE", "Only the selection"), k("texts", "TEKST", Ty::Bool, "Include texts (default true)"), MOVED_INTO] },
    Cmd {
        name: "CIV_COMPARE",
        doc: "Compare the open drawing with another version of it (a drawing, or a GWSW file that came back), object by object by identity (oi.id): new, changed (in words: field old → new, moved 3.00 m), followed (only computed levels, lengths or a shape that follows another object) and removed. Plain CAD entities are only counted. Draws an overlay on OI-COMPARE layers (replaced by the next run) and writes <drawing>_vergelijking.csv. Answers with the counts and the rows. The open drawing is not changed.",
        args: &[k("with", "MET", Ty::Path, "The other version: a drawing file or a GWSW .ttl (an .ifc must first be imported into a drawing)"), k("draw", "TEKENEN", Ty::Bool, "Draw the overlay (default true)"), k("clear", "WISSEN", Ty::Bool, "Only remove the overlay of the last comparison")],
    },
    Cmd {
        name: "CIV_POINTS_IMPORT",
        doc: "Import a survey point file (PNEZD/PENZD/CSV; separator and decimal comma detected).",
        args: &[req(w("path", Ty::Path, "Point file")), k("format", "FORMAAT", Ty::Choice(&["AUTO", "PNEZD", "PENZD", "NEZD", "ENZD"]), "File layout"), k("datum", "DATUM", Ty::Datum, "Vertical datum of the supplied heights, only when known. Does not convert heights."), k("codes", "CODES", Ty::Bool, "Point codes become linework and symbols"), k("code_table", "CODETABEL", Ty::Path, "Own code table")],
    },
    Cmd { name: "CIV_POINT", doc: "Place survey points; without z the ground height (TIN or AHN) is used.", args: &[req(w("points", Ty::Coords, "Points [[x, y(, z)], …]")), k("number", "NR", Ty::Text, "Point number"), k("code", "CODE", Ty::Text, "Point code")] },
    Cmd { name: "CIV_POINTS_EXPORT", doc: "Export the drawing's points (or the selection) to a point file.", args: &[k("path", "PAD", Ty::Path, "Output file"), k("format", "FORMAAT", Ty::Choice(&["AUTO", "PNEZD", "PENZD", "NEZD", "ENZD"]), "File layout")] },
    Cmd {
        name: "CIV_LANDXML",
        doc: "Import LandXML: points, surfaces (TIN) and alignments (lines, curves, spirals) with their design profile. Where existing ground overlaps, the one on top gives the height: by default a survey lies above a model and the later survey date (else the later import) on top. The result lists each overlap, which lies on top and how to change it. It also names what was not read (station equations that do not fit the alignment, circular and unsymmetrical vertical curves, a surface with a doubtful point) and voids that triangles still cover.",
        args: &[req(w("path", Ty::Path, "LandXML file")), FILE_CRS, REPLACES, ABOVE, BELOW, k("design", "ONTWERP", Ty::Text, "Surfaces of the file (names, several with ;) to read as a design (status N)")],
    },
    Cmd { name: "CIV_LANDXML_EXPORT", doc: "Export LandXML 1.2: survey points, TINs (existing and design), alignments with ground and design profile, corridor feature lines.", args: &[EXPORT_FILE, or(k("all", "ALLES", Ty::Bool, "Everything (default); false: only the selected objects, and with nothing selected everything"), "ALLES=ja"), MOVED_INTO] },
    Cmd {
        name: "CIV_TIN",
        doc: "Make a terrain (TIN, 3D faces on OG-TRIANGULATIE) from AHN in the project area, the survey points, the selection, a point cloud or a layer. status N makes a design surface.",
        args: &[k("source", "BRON", Ty::Choice(&["AUTO", "AHN", "PUNTEN", "SELECTIE", "PUNTENWOLK"]), "Source of the heights"), k("duplicates", "DUBBEL", Ty::Choice(&["HIGHEST", "LOWEST", "AVERAGE"]), "How to combine survey heights at the same spot"), k("zero_height", "NULHOOGTE", Ty::Bool, "Include selected lines at Z=0 without a recorded height"), k("roles", "ROLLEN", Ty::Text, "Survey points only: AUTO for table roles or GRD:punt;FL:breuklijn;TREE:weg. Use SELECTIE to limit to selected points."), k("code_table", "CODETABEL", Ty::Text, "Survey code table with optional tin roles"), k("layer", "LAAG", Ty::Text, "A layer as the source"), k("spacing", "AFSTAND", Ty::Num, "AHN point spacing (m)"), k("max_edge", "MAXRIBBE", Ty::Num, "Longest triangle edge (m)"), k("status", "STATUS", SURFACE, "B existing ground, N design surface"), LARGE, REPLACES, ABOVE, BELOW],
    },
    Cmd {
        name: "CIV_TERRAIN_ORDER",
        doc: "The order of the existing ground: where terrains overlap, the one on top gives the height. Without arguments: the order, the superseded surveys and each overlap with its largest height difference. terrain with above/below moves a terrain; terrain with replaces marks it as the revision of another (the old one moves to the V layers, stays in the drawing and is no longer read as ground); restore makes a superseded survey current again at its default place. One undo step.",
        args: &[k("terrain", "TERREIN", Ty::Text, "The terrain to move or that replaces (name or handle)"), k("above", "BOVEN", Ty::Text, "Put it directly above this terrain"), k("below", "ONDER", Ty::Text, "Put it directly under this terrain"), k("replaces", "VERVANGT", Ty::Text, "The survey it replaces (name or handle; several with ;)"), k("restore", "HERSTEL", Ty::Text, "A superseded survey (name or handle) to make current again")],
    },
    Cmd { name: "CIV_CONTOURS", doc: "Contour lines of a terrain (default: the existing ground).", args: &[k("interval", "INTERVAL", Ty::Num, "Interval (m)"), k("major_every", "HOOFD", Ty::Int, "Every n-th line is a major line"), k("surface", "OPPERVLAK", SURFACE, "B existing, N design")] },
    Cmd { name: "CIV_ELEVATION_ANALYSIS", doc: "Height analysis: the terrain coloured in height bands with a legend.", args: &[k("bands", "BANDEN", Ty::Int, "Number of bands"), k("surface", "OPPERVLAK", SURFACE, "B existing, N design")] },
    Cmd {
        name: "CIV_VOLUME",
        doc: "Earthwork (cut/fill m³): the design surface (N, or selected faces) against the existing ground, or the ground against a level.",
        args: &[k("design", "ONTWERP", Ty::Choice(&["PEIL"]), "PEIL: against a level"), GROUND, k("level", "PEIL", Ty::Num, "Level (m)"), k("cell", "CEL", Ty::Num, "Grid cell (m)")],
    },
    Cmd {
        name: "CIV_VOLUME_TIN",
        doc: "Exact cut and fill (prismoidal, TIN against TIN) of the design against the existing ground, with bulking and compaction factors and a cut/fill map in colour bands. design: BOUWRIJP (gradings only), PEIL (a level) or empty (selection / design surface N).",
        args: &[k("design", "ONTWERP", Ty::Choice(&["BOUWRIJP", "PEIL"]), "What the design is"), GROUND, k("level", "PEIL", Ty::Num, "Level (m)"), k("bulking", "LOSFACTOR", Ty::Num, "Bulking factor"), k("compaction", "VERDICHTING", Ty::Num, "Compaction factor"), k("bands", "BANDEN", Ty::Int, "Colour bands"), k("map", "KAART", Ty::Bool, "Draw the cut/fill map"), k("compare", "VERGELIJK", Ty::Bool, "Also compare with a grid method"), k("cell", "CEL", Ty::Num, "Grid cell of the comparison (m)")],
    },
    Cmd {
        name: "CIV_ALIGNMENT",
        doc: "Create an axis (alignment) with stationing, tangent points and radii: through points of intersection with curve radii, or from a line by handle. Under the name of an existing axis it revises that axis in the status it has (the design one, N, when both B and N have the name; STATUS= chooses); a new axis is N. With line set to an existing axis it changes that axis (points, name or begin station) and keeps what is not given, or refuses.",
        args: &[k("pis", "PI", Ty::Points, "Points of intersection"), k("radii", "R", Ty::Nums, "Curve radius per inner PI (m)"), k("line", "AS", Ty::Handle, "An existing axis to change, or a line or polyline to make an axis of"), NAME, k("start_station", "BEGIN", Ty::Num, "Station at the start (m)")],
    },
    Cmd { name: "CIV_ALIGNMENT_OFFSET", doc: "Offset lines beside an axis (m; left < 0).", args: &[AXIS, req(k("offsets", "VERSCHUIVING", Ty::Nums, "Offsets (m), left < 0"))] },
    Cmd { name: "CIV_STATION", doc: "Station and offset of points relative to an axis.", args: &[AXIS, req(w("points", Ty::Coords, "Points"))] },
    Cmd {
        name: "CIV_LONG_PROFILE",
        doc: "Length profile of an axis over the existing terrain (TIN, else AHN), with stationing, heights and an alignment band.",
        args: &[AXIS, AT, k("step", "STAP", Ty::Num, "Sample distance (m)"), k("exaggeration", "OVERHOGING", Ty::Num, "Vertical exaggeration")],
    },
    Cmd {
        name: "CIV_DESIGN_PROFILE",
        doc: "Design profile from either PVIs [station, height] or a line drawn in a long section. The line must lie in the specified alignment’s long section.",
        args: &[AXIS, LINE, k("pvis", "PVI", Ty::Pairs, "PVIs [[station, height], …]"), k("curve_length", "BOOG", Ty::Num, "Length of the vertical curves (m)")],
    },
    Cmd {
        name: "CIV_CROSS_SECTIONS",
        doc: "Cross sections along an axis over the terrain, in a grid of views.",
        args: &[AXIS, AT, k("every", "OM", Ty::Num, "A section every … m"), k("left", "LINKS", Ty::Num, "Width left (m)"), k("right", "RECHTS", Ty::Num, "Width right (m)"), k("exaggeration", "DOVERHOGING", Ty::Num, "Vertical exaggeration"), k("per_row", "PERRIJ", Ty::Int, "Views per row")],
    },
    Cmd { name: "CIV_CORRIDOR", doc: "Corridor: an assembly swept along an axis and its design profile (or a level / height above ground), daylight to the ground, design TIN (N), feature lines, cut/fill per section and volumes; optionally section views. Also over a station range with any assembly and targets.", args: CORRIDOR_ARGS },
    Cmd { name: "CIV_ASSEMBLIES", doc: "The corridor assemblies (profieltypen): presets and the user's JSON files, with their parts per side, pavement layers, conditions and targets.", args: &[] },
    Cmd {
        name: "CIV_ASSEMBLY",
        doc: "One corridor assembly in detail; copy_to copies it as a start for your own; at draws it as a template section.",
        args: &[req(k("name", "NAAM", Ty::Assembly, "Assembly name")), k("copy_to", "KOPIE", Ty::Text, "Name of the copy, in the user's assembly library (not in managed mode)"), k("at", "PLAATS", Ty::Point, "Where to draw the template section")],
    },
    Cmd {
        name: "CIV_JUNCTION",
        doc: "A T or X junction of a main road and a side road (axes with design profiles): corner radii (CROW-based default 8 m, an estimate), kerb returns, the side road tied in to the main road's cross slope, a TIN patch; the answer gives each arm's mouth station for its corridor.",
        args: &[req(k("main", "HOOFD", Ty::Handle, "Main road axis")), req(k("side", "ZIJ", Ty::Handle, "Side road axis")), k("radii", "R", Ty::Nums, "Corner radii (m)"), k("assembly", "PROFIELTYPE", Ty::Assembly, "Assembly of both"), k("main_assembly", "PROFIELTYPE_HOOFD", Ty::Assembly, "Assembly of the main road"), k("side_assembly", "PROFIELTYPE_ZIJ", Ty::Assembly, "Assembly of the side road"), k("level", "NIVEAU", Ty::Num, "Level (m)")],
    },
    Cmd {
        name: "CIV_ROUNDABOUT",
        doc: "A single-lane roundabout after CROW publication 126 on 2+ axes (3–6 arms): outer diameter, carriageway, overrunnable strip, entry and exit radii and splitter islands; 2D layout and a 3D surface falling outward. The answer gives each arm's mouth station.",
        args: &[req(k("axes", "ASSEN", Ty::Handles, "The axes of the arms")), k("centre", "MIDDEN", Ty::Point, "Centre"), k("kind", "TYPE", Ty::Choice(&["binnen", "buiten"]), "Inside or outside the built-up area"), k("diameter", "D", Ty::Num, "Outer diameter (m)"), k("assembly", "PROFIELTYPE", Ty::Assembly, "Assembly"), k("level", "NIVEAU", Ty::Num, "Level (m)")],
    },
    Cmd {
        name: "CIV_FEATURE_LINE",
        doc: "3D feature line (object data) from a line or points: heights from the ground (with grade breaks), from a start level and grades per segment (%), or fixed levels at corners ('2.5;;3' or '1:2.5;4:3'). Using the same line revises the feature line and keeps omitted settings.",
        args: &[LINE, POINTS, k("heights", "HOOGTE", Ty::Choice(&["MAAIVELD", "ONTWERP", "EIGEN"]), "Where the heights come from"), k("grade_breaks", "TUSSENPUNTEN", Ty::Bool, "Add grade breaks of the ground"), k("start_level", "START", Ty::Num, "Start level (m)"), k("grades_pct", "HELLING", Ty::Nums, "Grade per segment (%)"), k("levels", "PEILEN", Ty::Text, "Levels at corners, '2.5;;3' or '1:2.5;4:3'"), k("closed", "GESLOTEN", Ty::Bool, "Closed"), NAME],
    },
    Cmd {
        name: "CIV_FEATURE_LINE_LEVEL",
        doc: "Set the level of one corner of a feature line (corner number, or the corner nearest at).",
        args: &[FEATURE_LINE, k("corner", "PUNT", Ty::Int, "Corner number, from 1"), k("at", "BIJ", Ty::Point, "A point near the corner"), req(k("z", "Z", Ty::Num, "Level (m)"))],
    },
    Cmd { name: "CIV_FEATURE_LINE_RAISE", doc: "Raise or lower a whole feature line by dz.", args: &[FEATURE_LINE, req(k("dz", "DZ", Ty::Num, "Raise (+) or lower (−) all corners (m)"))] },
    Cmd {
        name: "CIV_FEATURE_LINE_POINT",
        doc: "Insert a height point in a feature line at a point.",
        args: &[FEATURE_LINE, req(k("at", "BIJ", Ty::Point, "Where to insert the height point")), k("z", "Z", Ty::Num, "Level (m); empty: from the line")],
    },
    Cmd {
        name: "CIV_FEATURE_LINE_GRADE",
        doc: "A constant grade between two corners of a feature line.",
        args: &[FEATURE_LINE, req(k("from_corner", "VAN", Ty::Int, "First corner of the grade")), req(k("to_corner", "TOT", Ty::Int, "Last corner of the grade")), k("grade_pct", "HELLING", Ty::Num, "Constant grade between the corners (%); empty: straight between their levels")],
    },
    Cmd {
        name: "CIV_PLATEAU",
        doc: "Building plot plateau from a closed line or points at a level, optionally with a fall (% towards N/NE/E/…/NW or degrees), sloping to the existing ground with separate cut and fill slopes (1:n); joins the combined design surface (N). Using the same line revises the plateau and keeps omitted settings.",
        args: &[LINE, POINTS, k("level", "PEIL", Ty::Num, "Level (m)"), k("fall_pct", "AFSCHOT", Ty::Num, "Fall (%)"), k("fall_direction", "RICHTING", Ty::Text, "Direction of the fall: N, NE, … or degrees"), k("level_point", "PEILPUNT", Ty::Point, "Where the level applies"), k("cut_slope", "TALUD_AF", Ty::Num, "Cut slope 1:n"), k("fill_slope", "TALUD_OP", Ty::Num, "Fill slope 1:n"), k("reach", "REIKWIJDTE", Ty::Num, "Search distance for the ground (m)"), NAME, k("join", "SAMENVOEGEN", Ty::Bool, "Join the design surface")],
    },
    Cmd {
        name: "CIV_SLOPE",
        doc: "Slope from a (feature) line on one side: to the ground (cut/fill slopes), over a width, or to a level; joins the design surface. Using the same line and side revises the slope and keeps omitted settings.",
        args: &[LINE, POINTS, k("side", "ZIJDE", Ty::Choice(&["LINKS", "RECHTS"]), "Side"), k("switch_side", "WISSEL", Ty::Bool, "Move the named slope to the other side"), k("to", "NAAR", Ty::Choice(&["MAAIVELD", "AFSTAND", "PEIL"]), "Slope to"), k("slope", "TALUD", Ty::Num, "Slope 1:n"), k("cut_slope", "TALUD_AF", Ty::Num, "Cut slope 1:n"), k("fill_slope", "TALUD_OP", Ty::Num, "Fill slope 1:n"), k("width", "BREEDTE", Ty::Num, "Width (m)"), k("level", "PEIL", Ty::Num, "Level (m)"), k("direction", "RICHTING", Ty::Choice(&["OP", "AF"]), "OP: upwards"), k("edge_level", "RANDPEIL", Ty::Num, "Level of the edge (m)"), NAME],
    },
    Cmd {
        name: "CIV_MASS_HAUL",
        doc: "Mass haul diagram of an axis from its corridor's cut and fill per section (or measured on the TINs): balance points, haul (m³·km), free haul and overhaul, surplus/shortage; drawn as a graph, returned per station.",
        args: &[AXIS, k("source", "BRON", Ty::Choice(&["AUTO", "CORRIDOR", "TIN"]), "Where cut and fill come from"), k("csv", "CSV", Ty::Path, "A section list to read instead of the corridor on the axis (a csv CIV_CORRIDOR wrote, or your own)"), k("factor", "FACTOR", Ty::Num, "Bulking factor"), k("reuse_pct", "HERGEBRUIK", Ty::Num, "Reuse of cut (%)"), k("free_haul", "VRIJ", Ty::Num, "Free haul distance (m)"), AT],
    },
    Cmd {
        name: "CIV_BAG3D",
        doc: "3D BAG buildings of the project area (LoD 1.2, 1.3 or 2.2): roof and wall meshes per building, a closed outline for a building without a model, underpass ceilings on a layer of their own. Each building carries its data (heights in m NAP, floors, homes, volume, roof and wall areas, roof directions, reliability, year measured); a clearance under a building says whether it was measured or assumed. The answer counts what has no model, is a plain block, may be wrong or changed since measured. style mooi (roof colours from the aerial photo, walls by building year, windows per storey), maquette (white model), realistisch (two plain colours) or nlcs (layer colours).",
        args: &[k("lod", "LOD", Ty::Choice(&["1.2", "1.3", "2.2"]), "Level of detail"), k("max", "MAX", Ty::Int, "Most buildings"), k("style", "STIJL", STYLE, "Look"), k("windows", "RAMEN", Ty::Bool, "false: plain facades without windows")],
    },
    Cmd { name: "CIV_AERIAL_TERRAIN", doc: "The AHN ground of the project area as a 3D surface coloured by the PDOK aerial photo.", args: &[k("cell", "CEL", Ty::Num, "Grid cell (m)")] },
    Cmd { name: "CIV_WATER_LEVEL", doc: "A water surface at a level (m NAP) over the project area, to see what floods; run again with another level to move it. Answers with the share of the area below that level.", args: &[req(k("level", "PEIL", Ty::Num, "Water level (m NAP)"))] },
    Cmd {
        name: "CIV_BGT3D",
        doc: "BGT in 3D: areas draped on the ground, buildings and walls extruded to the AHN surface, water at its level, bridges at deck height, posts and trees as symbols.",
        args: &[k("groups", "GROEPEN", Ty::Choices(&["wegen", "terrein", "water", "gebouwen", "kunstwerken", "scheidingen", "spoor", "inrichting", "vegetatie"]), "Which groups"), k("buildings", "PANDEN", Ty::Bool, "Include buildings"), k("colours", "KLEUR", Ty::Choice(&["realistisch", "nlcs"]), "Colours")],
    },
    Cmd {
        name: "CIV_CPT3D",
        doc: "The subsurface from the BRO: CPTs and geotechnical boreholes of the project area as 3D columns from the surface level down, one mesh per soil layer coloured by soil type, qc/Rf graphs beside the CPTs. Answers per column with BRO id, surface level and layers.",
        args: &[k("source", "BRON", BRO, "Which BRO data"), k("max", "MAX", Ty::Int, "Most columns"), k("radius", "STRAAL", Ty::Num, "Radius of the drawn columns (m), default 0.4, from 0.05 to 5. Not a search distance: the CPTs and boreholes come from the project area"), SOIL_MIN, k("graphs", "QC", Ty::Bool, "qc/Rf graphs"), k("labels", "LABELS", Ty::Bool, "Labels")],
    },
    Cmd {
        name: "CIV_KLIC3D",
        doc: "KLIC cables and pipes as 3D tubes under the AHN ground (at the usual cover depth per network type; depths in the delivery are named in the answer, not used yet), in IMKL colours. Without path the one delivery that is in this drawing (not in managed mode); with none or several in it, or its file gone, the answer asks for the path. Where no ground height is known within 80 m a cable is not drawn: a text stands there and the answer names it.",
        args: &[w("path", Ty::Path, "KLIC delivery: the Kadaster zip, or its extracted GI_gebiedsinformatielevering_*.xml"), k("scale", "VERGROOT", Ty::Num, "Thicken the tubes for overview pictures")],
    },
    Cmd {
        name: "CIV_SEE_THROUGH",
        doc: "Make the ground surfaces transparent (percent, default 70) so cables, pipes and CPT columns show beneath; all also buildings; off makes the ground opaque again.",
        args: &[k("percent", "PCT", Ty::Num, "Transparency (%)"), f("all", "ALLES", "Also buildings"), f("off", "UIT", "Opaque again")],
    },
    Cmd {
        name: "CIV_CITYGML",
        doc: "Import a CityGML (2.0/3.0, also IMGeo/BGT GML) or CityJSON (1.x/2.0, also .jsonl) file as 3D meshes in the project area, transformed to the project CRS.",
        args: &[req(w("path", Ty::Path, "CityGML or CityJSON file")), FILE_CRS, k("style", "STIJL", STYLE, "Look")],
    },
    Cmd { name: "CIV_SOIL_UNITS", doc: "The soil units of NEN 9997-1 table 2.b with their codes and parameters (γ, γsat, c', φ', Koppejan C'p/C's, Cc/(1+e0), Csw/(1+e0), Cα; cv is an estimate). Use the codes in layers and overrides.", args: &[] },
    Cmd { name: "CIV_SOIL_PROFILE", doc: "Soil profile along a line or axis from the BRO CPTs and boreholes within radius m: NEN 9997-1 soil units, layer boundaries interpolated between columns, drawn as a profile view and kept as a soil model for CIV_SLOPE_STABILITY and CIV_SETTLEMENT. Netherlands only.", args: SOIL_PROFILE_ARGS },
    Cmd { name: "CIV_SLOPE_STABILITY", doc: "Slope stability of a cross section (a line across a dike, embankment or ditch bank, or square to an axis at a station): Bishop simplified or the ordinary method of slices, search for the critical circle, pore pressures from a phreatic level or line, a surcharge strip. Answers with the factor of safety, circle and slices. A calculation aid.", args: SLOPE_STABILITY_ARGS },
    Cmd { name: "CIV_SETTLEMENT", doc: "Settlement of a fill (the design surface N above the ground, or height m over an area): Boussinesq stress, primary and secondary compression (Koppejan or Terzaghi), consolidation in time. Draws a map and a settlement–time graph. A calculation aid.", args: SETTLEMENT_ARGS },
];
