use super::units::Stated;

const DEGREE: f64 = std::f64::consts::PI / 180.0;

enum Value {
    Text(String),
    Number(f64),
    Node(Node),
}

struct Node {
    keyword: String,
    values: Vec<Value>,
}

impl Node {
    fn child<'a>(&'a self, keyword: &'a str) -> Option<&'a Node> {
        self.children(keyword).next()
    }

    fn children<'a>(&'a self, keyword: &'a str) -> impl Iterator<Item = &'a Node> {
        self.values.iter().filter_map(move |v| match v {
            Value::Node(n) if n.keyword.eq_ignore_ascii_case(keyword) => Some(n),
            _ => None,
        })
    }

    fn text(&self) -> Option<&str> {
        self.values.iter().find_map(|v| match v {
            Value::Text(t) => Some(t.as_str()),
            _ => None,
        })
    }

    fn numbers(&self) -> Vec<f64> {
        self.values.iter().filter_map(|v| match v {
            Value::Number(n) => Some(*n),
            _ => None,
        }).collect()
    }

    fn number(&self) -> Option<f64> {
        self.numbers().first().copied()
    }
}

struct Parser<'a> {
    rest: &'a str,
}

impl Parser<'_> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip();
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn word(&mut self) -> Option<String> {
        self.skip();
        let end = self.rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '-' || c == '+')).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        (!word.is_empty()).then(|| word.to_string())
    }

    fn quoted(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut chars = self.rest.char_indices();
        while let Some((i, c)) = chars.next() {
            if c == '"' {
                if self.rest[i + 1..].starts_with('"') {
                    out.push('"');
                    chars.next();
                } else {
                    self.rest = &self.rest[i + 1..];
                    return Some(out);
                }
            } else {
                out.push(c);
            }
        }
        None
    }

    fn value(&mut self) -> Option<Value> {
        if self.eat('"') {
            return self.quoted().map(Value::Text);
        }
        let word = self.word()?;
        if let Ok(n) = word.parse::<f64>() {
            return Some(Value::Number(n));
        }
        self.skip();
        if self.rest.starts_with(['[', '(']) {
            return self.node(word).map(Value::Node);
        }
        Some(Value::Text(word))
    }

    fn node(&mut self, keyword: String) -> Option<Node> {
        if !(self.eat('[') || self.eat('(')) {
            return None;
        }
        let mut values = Vec::new();
        loop {
            if self.eat(']') || self.eat(')') {
                return Some(Node { keyword, values });
            }
            values.push(self.value()?);
            self.eat(',');
        }
    }
}

fn parse(wkt: &str) -> Option<Node> {
    let mut parser = Parser { rest: wkt.trim_start_matches('\u{feff}').trim() };
    let keyword = parser.word()?;
    parser.node(keyword)
}

fn key(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

fn degrees_per_unit(geogcs: &Node) -> f64 {
    geogcs.child("UNIT").and_then(Node::number).unwrap_or(DEGREE) / DEGREE
}

fn geographic_terms(geogcs: &Node) -> Option<Vec<String>> {
    let datum = geogcs.child("DATUM")?;
    let spheroid = datum.child("SPHEROID").or_else(|| datum.child("ELLIPSOID"))?.numbers();
    let (a, rf) = (*spheroid.first()?, spheroid.get(1).copied().unwrap_or(0.0));
    let mut terms = vec![if rf == 0.0 { format!("+a={a} +b={a}") } else { format!("+a={a} +rf={rf}") }];
    if let Some(shift) = datum.child("TOWGS84").map(Node::numbers).filter(|v| v.len() == 3 || v.len() == 7) {
        terms.push(format!("+towgs84={}", shift.iter().map(f64::to_string).collect::<Vec<_>>().join(",")));
    }
    let meridian = geogcs.child("PRIMEM").and_then(Node::number).unwrap_or(0.0) * degrees_per_unit(geogcs);
    if meridian != 0.0 {
        terms.push(format!("+pm={meridian}"));
    }
    Some(terms)
}

fn projection(method: &str) -> Option<&'static str> {
    Some(match key(method).as_str() {
        "transversemercator" | "gausskruger" => "tmerc",
        "lambertconformalconic1sp" | "lambertconformalconic2sp" | "lambertconformalconic" => "lcc",
        "obliquestereographic" | "doublestereographic" => "sterea",
        "mercator" | "mercator1sp" | "mercator2sp" => "merc",
        "albersconicequalarea" | "albers" => "aea",
        "lambertazimuthalequalarea" => "laea",
        "cassinisoldner" | "cassini" => "cass",
        "polyconic" => "poly",
        "equidistantconic" => "eqdc",
        "azimuthalequidistant" => "aeqd",
        "newzealandmapgrid" => "nzmg",
        _ => return None,
    })
}

fn projected_terms(projcs: &Node, comparing: bool) -> Option<Vec<String>> {
    let method = projcs.child("PROJECTION")?.text()?;
    let proj = projection(method)?;
    let unit = projcs.child("UNIT").and_then(Node::number).unwrap_or(1.0);
    let geogcs = projcs.child("GEOGCS")?;
    let angle = degrees_per_unit(geogcs);
    let mut terms = vec![format!("+proj={proj}")];
    let mut origin = None;
    for parameter in projcs.children("PARAMETER") {
        let (Some(name), Some(value)) = (parameter.text(), parameter.number()) else { return None };
        let degrees = value * angle;
        let term = match key(name).as_str() {
            "latitudeoforigin" | "latitudeofcenter" => {
                origin = Some(degrees);
                format!("+lat_0={degrees}")
            }
            "centralmeridian" | "longitudeoforigin" | "longitudeofcenter" => format!("+lon_0={degrees}"),
            "scalefactor" => format!("+k_0={value}"),
            "falseeasting" => format!("+x_0={}", value * unit),
            "falsenorthing" => format!("+y_0={}", value * unit),
            "standardparallel1" => format!("+lat_1={degrees}"),
            "standardparallel2" => format!("+lat_2={degrees}"),
            _ if !comparing && value == 0.0 => continue,
            _ => return None,
        };
        terms.push(term);
    }
    if key(method) == "lambertconformalconic1sp" {
        terms.push(format!("+lat_1={}", origin.unwrap_or(0.0)));
    }
    if proj == "merc" {
        if let Some(i) = terms.iter().position(|t| t.starts_with("+lat_1=")) {
            terms[i] = terms[i].replacen("+lat_1=", "+lat_ts=", 1);
        }
    }
    terms.push(if unit == 1.0 { "+units=m".into() } else { format!("+to_meter={unit}") });
    terms.extend(geographic_terms(geogcs)?);
    Some(terms)
}

pub fn height_unit(wkt: &str) -> Option<Stated> {
    let (_, vertical) = wkt.split_once("VERT")?;
    let (_, unit) = vertical.rsplit_once("UNIT[")?;
    unit.split([',', ']']).nth(1)?.trim().parse().ok().filter(|m: &f64| m.is_finite() && *m > 0.0).map(Stated::Metres)
}

pub struct Identity {
    pub name: Option<String>,
    pub code: Option<String>,
}

fn first_node(node: &Node) -> Option<&Node> {
    node.values.iter().find_map(|v| match v {
        Value::Node(n) => Some(n),
        _ => None,
    })
}

fn utm_axes(crs: &Node, name: &str) -> Option<String> {
    if !crs.is_one_of(&["PROJCS", "PROJCRS", "PROJECTEDCRS"]) || !name.to_ascii_uppercase().contains("UTM") { return None; }
    let parameters = crs.child("CONVERSION").unwrap_or(crs);
    let offset = parameters.children("PARAMETER").find(|p| p.text().is_some_and(|s| key(s) == "falseeasting"))?.number()?;
    let north = matches!(crs.child("AXIS")?.values.get(1)?, Value::Text(direction) if direction.eq_ignore_ascii_case("north"));
    let axes = match (offset >= 1_000_000.0, north) {
        (true, true) => "N-zE",
        (true, false) => "zE-N",
        (false, true) => "N-E",
        (false, false) => return None,
    };
    let code = super::crs::code_for_name(&format!("{name} ({axes})"))?;
    if !super::crs::counts_in(&code, crs.metres_per_unit()?) { return None; }
    let info = super::crs::known(&code)?;
    let expected = info.proj4.split_whitespace().find_map(|term| term.strip_prefix("+x_0=")?.parse::<f64>().ok()).unwrap_or(500000.0);
    (offset == expected).then_some(code)
}

fn identity_of(crs: &Node) -> Identity {
    let code = crs.children("AUTHORITY").chain(crs.children("ID")).find_map(|id| {
        let authority = id.text()?.to_ascii_uppercase();
        let number = match id.values.get(1)? {
            Value::Text(t) => t.trim().parse::<u64>().ok()?,
            Value::Number(n) => *n as u64,
            Value::Node(_) => return None,
        };
        matches!(authority.as_str(), "EPSG" | "ESRI").then(|| format!("{authority}:{number}"))
    });
    let name = crs.text().map(str::to_string);
    let code = code.or_else(|| utm_axes(crs, name.as_deref()?));
    Identity { name, code }
}

fn horizontal(root: &Node) -> Option<&Node> {
    match root.keyword.to_ascii_uppercase().as_str() {
        "BOUNDCRS" => horizontal(first_node(root.child("SOURCECRS")?)?),
        "COMPD_CS" | "COMPOUNDCRS" => horizontal(first_node(root)?),
        _ => Some(root),
    }
}

impl Node {
    fn is_one_of(&self, keywords: &[&str]) -> bool {
        keywords.iter().any(|keyword| self.keyword.eq_ignore_ascii_case(keyword))
    }

    fn metres_per_unit(&self) -> Option<f64> {
        let unit = |node: &Node| node.child("LENGTHUNIT").or_else(|| node.child("UNIT")).and_then(Node::number);
        unit(self).or_else(|| self.children("AXIS").find_map(unit))
    }
}

pub fn projected_metres_per_unit(wkt: &str) -> Option<f64> {
    let root = parse(wkt.trim())?;
    horizontal(&root)?.metres_per_unit().filter(|_| horizontal(&root).is_some_and(|crs| crs.is_one_of(&["PROJCS", "PROJCRS", "PROJECTEDCRS"])))
}

pub fn metres_per_unit(wkt: &str) -> Option<f64> {
    let root = parse(wkt.trim())?;
    let crs = horizontal(&root)?;
    if crs.is_one_of(&["GEOGCS", "GEOGCRS", "GEOGRAPHICCRS", "GEODCRS", "GEODETICCRS", "GEOCCS"]) {
        return Some(super::crs::METRES_PER_DEGREE);
    }
    crs.metres_per_unit()
}

pub fn identity(wkt: &str) -> Option<Vec<Identity>> {
    let root = parse(wkt.trim())?;
    let mut crs = &root;
    let mut found = Vec::new();
    loop {
        match crs.keyword.to_ascii_uppercase().as_str() {
            "BOUNDCRS" => crs = first_node(crs.child("SOURCECRS")?)?,
            "COMPD_CS" | "COMPOUNDCRS" => {
                found.push(identity_of(crs));
                crs = first_node(crs)?;
            }
            _ => {
                found.push(identity_of(crs));
                return Some(found);
            }
        }
    }
}

pub fn datum_identity(wkt: &str) -> Option<(Identity, Option<Identity>)> {
    let whole = parse(wkt)?;
    let root = horizontal(&whole)?;
    let geogcs = if root.keyword.eq_ignore_ascii_case("GEOGCS") { root } else { root.child("GEOGCS")? };
    let datum = geogcs.child("DATUM").map(identity_of).map(|Identity { name, code }| Identity { name: name.map(|n| n.strip_prefix("D_").unwrap_or(&n).to_string()), code });
    Some((identity_of(geogcs), datum))
}

pub(super) fn projection_for_comparison(wkt: &str, preferred: &str) -> Option<String> {
    let whole = parse(wkt.trim())?;
    let root = horizontal(&whole)?;
    root.child("PARAMETER")?;
    let geog = root.child("GEOGCS")?;
    let ellipse = geog.child("DATUM")?.child("SPHEROID")?;
    if *ellipse.numbers().get(1)? <= 0.0 || root.child("EXTENSION").is_some() {
        return None;
    }
    if geog.child("PRIMEM")?.number()? != 0.0 && (degrees_per_unit(geog) - 1.0).abs() > 1e-12 {
        return None;
    }
    if preferred == "EPSG:3857" && matches!(key(root.child("PROJECTION")?.text()?).as_str(), "mercator" | "mercator1sp" | "mercator2sp")
        && ellipse.numbers().first() == Some(&6378137.0) && geog.child("PRIMEM")?.number()? == 0.0
        && root.children("PARAMETER").all(|p| match p.text().map(key).as_deref() {
            Some("scalefactor") => p.number() == Some(1.0),
            Some("centralmeridian" | "latitudeoforigin" | "standardparallel1" | "falseeasting" | "falsenorthing") => p.number() == Some(0.0),
            _ => false,
        })
    {
        return None;
    }
    Some(projected_terms(root, true)?.join(" "))
}

pub fn to_proj4(wkt: &str) -> Option<(String, String)> {
    let whole = parse(wkt.trim())?;
    let root = horizontal(&whole)?;
    let terms = match root.keyword.to_ascii_uppercase().as_str() {
        "PROJCS" => projected_terms(root, false)?,
        "GEOGCS" if (degrees_per_unit(root) - 1.0).abs() < 1e-12 => {
            let mut terms = vec!["+proj=longlat".to_string()];
            terms.extend(geographic_terms(root)?);
            terms
        }
        _ => return None,
    };
    Some((root.text()?.to_string(), terms.join(" ") + " +no_defs"))
}
