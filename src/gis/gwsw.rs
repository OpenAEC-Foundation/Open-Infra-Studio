use super::ogcapi;
use super::site::Site;
use super::vector::Feature;

pub const API: &str = "https://api.pdok.nl/rioned/beheer-stedelijk-watersystemen-gwsw/ogc/v1";

pub const COLLECTIONS: &[(&str, &str)] = &[
    ("beheerleiding", "Leidingen"),
    ("aansluitingleiding", "Aansluitleidingen"),
    ("beheerput", "Putten"),
    ("beheerbouwwerk", "Bouwwerken (gemalen, uitlaten)"),
    ("beheerpomp", "Pompen"),
    ("aansluitingpunt", "Aansluitpunten"),
];

fn term_of(s: &str) -> String {
    s.rsplit(['/', '#']).next().unwrap_or(s).to_string()
}

pub fn term(v: Option<&serde_json::Value>) -> String {
    v.and_then(|v| v.as_str()).map(term_of).unwrap_or_default()
}

pub const SYSTEM_FIELD: &str = "systeem";
pub const SYSTEM_NOT_GIVEN: (&str, &str) = ("stelsel niet opgegeven", "system not given");
pub const SIZE_NOT_GIVEN: (&str, &str) = ("maat niet opgegeven", "size not given");

pub fn told((nl, en): (&'static str, &'static str)) -> &'static str {
    crate::lang::tr(nl, en)
}

fn stated_system(word: &str) -> Option<&'static str> {
    let word = word.to_ascii_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|p| word.contains(p));
    Some(match () {
        _ if says(&["drain", "dt_riool"]) => "DRAINAGE",
        _ if says(&["druk", "pers", "pompunit", "mechanische", "spoelleiding"]) || word == "leidingsegment" => "PERSLEIDING",
        _ if says(&["vacuum"]) => "VACUUMLEIDING",
        _ if says(&["infiltr", "dit_riool"]) => "ITR",
        _ if says(&["hemelwater", "regenwater", "hwa", "lijngoot"]) => "HWA",
        _ if says(&["vuilwater", "afvalwater", "dwa"]) => "DWA",
        _ if says(&["gemengd", "gwa"]) => "GWA",
        _ => return None,
    })
}

pub fn system(kind: &str, stelseltype: &str) -> Option<&'static str> {
    stated_system(kind).or_else(|| stated_system(stelseltype))
}

fn names_a_network(class: &str) -> bool {
    let class = class.to_ascii_lowercase();
    class.contains("stelsel") || class.ends_with("riolering")
}

pub fn family(kind: &str, stelseltype: &str) -> &'static str {
    system(kind, stelseltype).unwrap_or("OVERIG")
}

pub fn manhole_size(breadth: Option<f64>, length: Option<f64>, shape: Option<&str>) -> Option<[f64; 2]> {
    let usable = |v: Option<f64>| v.filter(|v| (100.0..=10_000.0).contains(v));
    let round = shape.is_none_or(|v| v.to_ascii_lowercase().contains("rond"));
    match (usable(breadth), usable(length)) {
        (Some(b), Some(l)) if !round && (b - l).abs() > 1.0 => Some([b, l]),
        (b, l) => b.or(l).map(|d| [d, 0.0]),
    }
}

pub struct Unstated {
    pub system: bool,
    pub size: bool,
}

impl Unstated {
    pub fn by_source(layer: &str, field: impl Fn(&str) -> Option<String>) -> Unstated {
        let unsaid = |k: &str, words: (&str, &str)| field(k).is_some_and(|v| v == words.0 || v == words.1);
        let (system, size) = (unsaid("stelsel", SYSTEM_NOT_GIVEN), unsaid("afmeting", SIZE_NOT_GIVEN));
        if field("riool").is_some() {
            return Unstated { system, size };
        }
        let from_gwsw = size || ["dataset", "stelseltype", SYSTEM_FIELD].iter().any(|k| field(k).is_some());
        if from_gwsw { Unstated::by_gwsw(layer, field) } else { Unstated { system: false, size: false } }
    }

    pub fn by_gwsw(layer: &str, field: impl Fn(&str) -> Option<String>) -> Unstated {
        let object = crate::nlcs::parse_layer(layer).ok().filter(|l| l.group == "RI").map(|l| l.object);
        let (Some(object), Some(kind)) = (object, field("type")) else { return Unstated { system: false, size: false } };
        let number = |k: &str| field(k).and_then(|v| v.replace(',', ".").parse().ok());
        Unstated {
            system: system(&term_of(&kind), &field("stelseltype").map(|s| term_of(&s)).unwrap_or_default()).is_none(),
            size: object.contains("PUT") && !object.contains("AANSLUIT") && manhole_size(number("breedte_put"), number("lengte_put"), field("vorm_put").as_deref()).is_none(),
        }
    }

    pub fn words(&self) -> Vec<&'static str> {
        [(self.system, SYSTEM_NOT_GIVEN), (self.size, SIZE_NOT_GIVEN)].into_iter().filter(|(unsaid, _)| *unsaid).map(|(_, words)| told(words)).collect()
    }
}

pub fn size(f: &Feature) -> Option<String> {
    let [width, height] = ["breedte_leiding", "hoogte_leiding"].map(|key| millimetres(f, key));
    match (width?, height) {
        (width, Some(height)) if !is_round(f) => Some(format!("{width}×{height}")),
        (width, _) => Some(width.to_string()),
    }
}

pub fn is_round(f: &Feature) -> bool {
    match term(f.props.get("vorm_leiding")).to_ascii_lowercase().as_str() {
        "" => millimetres(f, "hoogte_leiding").is_none_or(|height| millimetres(f, "breedte_leiding") == Some(height)),
        shape => shape == "rond",
    }
}

pub fn is_wrongly_called_round(f: &Feature, layer: &str) -> bool {
    !is_round(f) && millimetres(f, "breedte_leiding").is_some_and(|width| layer.contains(&format!("_{width}-")))
}

fn sections_in_layer_names(f: &Feature) -> Vec<String> {
    let [width, height] = ["breedte_leiding", "hoogte_leiding"].map(|key| millimetres(f, key));
    if is_round(f) {
        return width.map(|diameter| diameter.to_string()).into_iter().collect();
    }
    if !term(f.props.get("vorm_leiding")).to_ascii_lowercase().starts_with("ei") {
        return Vec::new();
    }
    width.zip(height).map(|(width, height)| format!("EI_{width}X{height}")).into_iter().chain(["EI".to_string()]).collect()
}

fn millimetres(f: &Feature, key: &str) -> Option<i64> {
    f.props.get(key).and_then(|v| v.as_f64()).filter(|mm| *mm > 0.0).map(|mm| mm.round() as i64)
}

pub fn material_word(f: &Feature) -> Option<&'static str> {
    use crate::lang::tr;
    Some(match material(&term(f.props.get("materiaal_leiding")))? {
        "BETON" => tr("beton", "concrete"),
        "GRES" => tr("gres", "VC"),
        "GIETIJZER" => tr("gietijzer", "CI"),
        "STAAL" => tr("staal", "steel"),
        "METSELWERK" => tr("metselwerk", "masonry"),
        "ASBESTCEMENT" => tr("asbestcement", "AC"),
        plastic => plastic,
    })
}

fn material(m: &str) -> Option<&'static str> {
    let m = m.to_ascii_lowercase();
    Some(match () {
        _ if m.contains("beton") => "BETON",
        _ if m.contains("gres") => "GRES",
        _ if m.contains("pvc") => "PVC",
        _ if m == "pe" || m.contains("polyethyleen") || m.starts_with("hdpe") => "PE",
        _ if m == "pp" || m.contains("polypropyleen") => "PP",
        _ if m.contains("gietijzer") => "GIETIJZER",
        _ if m.contains("staal") => "STAAL",
        _ if m.contains("metsel") => "METSELWERK",
        _ if m.contains("asbest") => "ASBESTCEMENT",
        _ => return None,
    })
}

fn own_pipe_object(kind: &str) -> Option<&'static str> {
    [
        ("duiker", "DUIKER"),
        ("mantelbuis", "MANTELBUIS"),
        ("overstortleiding", "OVERSTORTLEIDING"),
        ("bergbezinkleiding", "BERGBEZINKLEIDING"),
        ("bergingsleiding", "BERGINGSLEIDING"),
        ("zinker", "ZINKER"),
        ("geboordeleiding", "GEBOORDELEIDING"),
        ("ontluchtingsleiding", "ONTLUCHTINGSLEIDING"),
        ("blusriool", "BLUSRIOOL"),
        ("volgeschuimdeleiding", "LOZELEIDING_VOLGESCHUIMD"),
        ("gedammerdeleiding", "LOZELEIDING"),
        ("lozeleiding", "LOZELEIDING"),
        ("transport", "TRANSPORTLEIDING"),
        ("dt_riool", "TRANSPORTLEIDING"),
    ]
    .into_iter()
    .find_map(|(word, object)| kind.contains(word).then_some(object))
}

fn nlcs_candidates(collection: &str, f: &Feature) -> Vec<String> {
    let kind = term(f.props.get("type"));
    let sys = family(&kind, &term(f.props.get("stelseltype")));
    let kind = kind.to_ascii_lowercase();
    let mat = material(&term(f.props.get("materiaal_leiding")));
    let sections = sections_in_layer_names(f);
    let mut out = Vec::new();
    match collection {
        "beheerleiding" => {
            let base = match sys {
                "DRAINAGE" => "DRAINAGE_DRAIN".to_string(),
                "PERSLEIDING" | "VACUUMLEIDING" => sys.to_string(),
                s => format!("{s}_RIOOLLEIDING"),
            };
            let families: &[&str] = if stated_system(&kind).is_some() { &[sys] } else { &[sys, "OVERIG"] };
            let own = own_pipe_object(&kind).into_iter().flat_map(|object| families.iter().map(move |family| format!("{family}_{object}")));
            for base in own.chain([base]) {
                if let Some(m) = mat {
                    out.extend(sections.iter().map(|section| format!("{base}_{m}_{section}")));
                    out.push(format!("{base}_{m}"));
                }
                out.push(base);
            }
        }
        "aansluitingleiding" => {
            let what = if kind.contains("kolk") { "KOLKAANSLUITLEIDING" } else if kind.contains("goot") { "GOOT_LIJNGOOT" } else { "PERCEELAANSLUITLEIDING" };
            out.push(format!("{sys}_{what}"));
            out.push(format!("{sys}_RIOOLLEIDING"));
        }
        "beheerput" => {
            let sub = if kind.contains("blinde") { "BLINDEPUT" } else if kind.contains("pomp") { "POMPPUT" } else if kind.contains("overstort") { "OVERSTORTPUT" } else { "INSPECTIEPUT" };
            out.push(format!("{sys}_RIOOLPUT_{sub}"));
            if kind.contains("inspectie") {
                out.push(format!("{sys}_RIOOLPUT_INSPECTIE"));
            }
            out.push(format!("{sys}_RIOOLPUT"));
            out.push(format!("{sys}_PUT"));
        }
        "beheerbouwwerk" | "beheerpomp" => {
            if kind.contains("uitlaat") || kind.contains("uitstroom") || kind.contains("overstort") {
                out.push(format!("{sys}_UITLAATCONSTRUCTIE"));
            } else if sys != "OVERIG" || kind.contains("gemaal") || kind.contains("put") {
                out.push(format!("{sys}_RIOOLPUT_POMPPUT"));
                out.push(format!("{sys}_RIOOLPUT"));
                out.push(format!("{sys}_PUT"));
            }
        }
        _ if kind.contains("kolk") => {
            for (word, object) in [("infiltratie", "INFILTRATIE"), ("trottoir", "TROTTOIRKOLK"), ("straat", "STRAATKOLK"), ("combi", "COMBIKOLK")] {
                if kind.contains(word) {
                    out.push(format!("{sys}_KOLK_{object}"));
                }
            }
            out.push(format!("{sys}_KOLK"));
        }
        _ => {
            out.push(format!("{sys}_PERCEELAANSLUITPUNT"));
            out.push(format!("{sys}_AANSLUITPUT"));
        }
    }
    out.push(sys.to_string());
    out
}

pub fn nlcs_object(collection: &str, f: &Feature) -> Option<&'static crate::nlcs::Object> {
    nlcs_candidates(collection, f).iter().find_map(|name| crate::nlcs::object_by_name("RI", name))
}

pub fn fetch(site: &Site, collections: &[&str], progress: &dyn Fn(String)) -> Result<Vec<(String, Vec<Feature>)>, String> {
    let b = if site.crs == "EPSG:28992" {
        site.bbox()
    } else {
        super::site::envelope(site.bbox(), &super::crs::Transformer::new(&site.crs, "EPSG:28992")?)?
    };
    ogcapi::fetch_collections(API, collections, b, None, progress)
}

pub const OROX_VERSIE: &str = "1.7";
pub const OROX_NS: &str = "http://data.gwsw.nl/1.7/totaal/";
const GML_NS: &str = "http://www.opengis.net/gml/3.2";

pub struct OroxStelsel {
    pub iri: String,
    pub klasse: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    pub iri: String,
    pub id: uuid::Uuid,
}

impl Subject {
    pub fn of(id: uuid::Uuid, source: Option<&str>) -> Subject {
        Subject { iri: source.map(str::to_string).unwrap_or_else(|| format!("urn:uuid:{id}")), id }
    }
}

pub struct OroxPut {
    pub subject: Subject,
    pub naam: String,
    pub klasse: String,
    pub stelsel: usize,
    pub xy: [f64; 2],
    pub maaiveld: Option<f64>,
    pub maat: Option<[f64; 2]>,
    pub hoogte: Option<f64>,
    pub materiaal: Option<String>,
    pub ontwerp: bool,
}

pub struct OroxLeiding {
    pub subject: Subject,
    pub naam: String,
    pub klasse: String,
    pub stelsel: usize,
    pub van: usize,
    pub naar: usize,
    pub punten: Vec<[f64; 2]>,
    pub breedte: f64,
    pub materiaal: String,
    pub lengte: f64,
    pub bob_van: Option<f64>,
    pub bob_naar: Option<f64>,
    pub ontwerp: bool,
    pub geschat: [bool; 2],
}

pub struct Orox {
    pub app: String,
    pub datum: String,
    pub stelsels: Vec<OroxStelsel>,
    pub putten: Vec<OroxPut>,
    pub leidingen: Vec<OroxLeiding>,
}

fn ttl_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn ttl_iri(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('<');
    for c in s.chars() {
        if c <= ' ' || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\') {
            let mut b = [0u8; 4];
            for byte in c.encode_utf8(&mut b).bytes() {
                o.push_str(&format!("%{byte:02X}"));
            }
        } else {
            o.push(c);
        }
    }
    o.push('>');
    o
}

pub fn orox_local(s: &str) -> String {
    let v: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if v.is_empty() { "x".into() } else { v }
}

fn gml_point(p: [f64; 2]) -> String {
    ttl_str(&format!("<gml:Point xmlns:gml=\"{GML_NS}\"><gml:pos>{:.3} {:.3}</gml:pos></gml:Point>", p[0], p[1])) + "^^geo:gmlLiteral"
}

fn gml_line(pts: &[[f64; 2]]) -> String {
    let list: Vec<String> = pts.iter().map(|p| format!("{:.3} {:.3}", p[0], p[1])).collect();
    ttl_str(&format!("<gml:LineString xmlns:gml=\"{GML_NS}\"><gml:posList srsDimension=\"2\">{}</gml:posList></gml:LineString>", list.join(" "))) + "^^geo:gmlLiteral"
}

fn part(of: &Subject, role: &str) -> String {
    ttl_iri(&format!("urn:uuid:{}", crate::identity::derive(of.id, &format!("gwsw:{role}"))))
}

#[derive(Default)]
struct Statements(String);

impl Statements {
    fn add(&mut self, node: &str, class: &str, pairs: &[(&str, String)]) {
        self.0.push_str(&format!("{node} a gwsw:{class}"));
        for (p, o) in pairs {
            self.0.push_str(&format!(" ;\n    {p} {o}"));
        }
        self.0.push_str(" .\n");
    }

    fn aspect(&mut self, of: &Subject, class: &str, value: String) -> String {
        let node = part(of, class);
        let (p, v) = if value.starts_with("gwsw:") { ("gwsw:hasReference", value) } else { ("gwsw:hasValue", value) };
        self.add(&node, class, &[(p, v)]);
        node
    }

    fn status(&mut self, of: &Subject, design: bool) -> String {
        self.aspect(of, "StatusFunctioneren", if design { "gwsw:InOntwerp" } else { "gwsw:InGebruik" }.into())
    }
}

pub fn write_orox(o: &Orox) -> String {
    let mut t = String::new();
    t.push_str("@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n");
    t.push_str("@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n");
    t.push_str("@prefix owl: <http://www.w3.org/2002/07/owl#> .\n");
    t.push_str("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    t.push_str("@prefix geo: <http://www.opengis.net/ont/geosparql#> .\n");
    t.push_str(&format!("@prefix gwsw: <{OROX_NS}> .\n\n"));
    let mut networks: Vec<&str> = o.stelsels.iter().map(|s| s.iri.as_str()).collect();
    networks.sort_unstable();
    let dataset = crate::identity::derive(crate::identity::derive(uuid::Uuid::nil(), "gwsw:dataset"), &networks.join(" "));
    t.push_str(&format!("{} a owl:Ontology ;\n    owl:versionInfo {} .\n\n", ttl_iri(&format!("urn:uuid:{dataset}")), ttl_str(&format!("Export for GWSW {OROX_VERSIE} from {}, {}", o.app, o.datum))));
    for s in &o.stelsels {
        t.push_str(&format!("{} a gwsw:{} ;\n    rdfs:label {} .\n\n", ttl_iri(&s.iri), s.klasse, ttl_str(&s.label)));
    }
    for p in &o.putten {
        let of = &p.subject;
        let mut st = Statements::default();
        let ori = part(of, "Putorientatie");
        let mut aspects = vec![ori.clone()];
        if let Some([breadth, length]) = p.maat {
            let round = length <= 0.0;
            aspects.push(st.aspect(of, "BreedtePut", format!("{breadth:.0}")));
            aspects.push(st.aspect(of, "LengtePut", format!("{:.0}", if round { breadth } else { length })));
            if round {
                aspects.push(st.aspect(of, "DiameterPut", format!("{breadth:.0}")));
            }
            aspects.push(st.aspect(of, "VormPut", format!("gwsw:{}", if round { "Rond" } else { "Rechthoekig" })));
        }
        if let Some(h) = p.hoogte {
            aspects.push(st.aspect(of, "HoogtePut", format!("{h:.0}")));
        }
        if let Some(m) = &p.materiaal {
            aspects.push(st.aspect(of, "MateriaalPut", format!("gwsw:{m}")));
        }
        aspects.push(st.status(of, p.ontwerp));
        let mut orientation = vec![("gwsw:hasAspect", st.aspect(of, "Punt", gml_point(p.xy)))];
        if let Some(z) = p.maaiveld {
            let ground = part(of, "Maaiveldorientatie");
            let level = st.aspect(of, "Maaiveldhoogte", format!("{z:.3}"));
            st.add(&ground, "Maaiveldorientatie", &[("gwsw:hasAspect", level)]);
            orientation.push(("gwsw:hasConnection", ground));
        }
        st.add(&ori, "Putorientatie", &orientation);
        t.push_str(&format!(
            "{} a gwsw:{} ;\n    rdfs:label {} ;\n    gwsw:isPartOf {} ;\n    gwsw:hasAspect {} .\n{}\n",
            ttl_iri(&of.iri), p.klasse, ttl_str(&p.naam), ttl_iri(&o.stelsels[p.stelsel].iri), aspects.join(" ,\n        "), st.0
        ));
    }
    for l in &o.leidingen {
        let of = &l.subject;
        let mut st = Statements::default();
        let ori = part(of, "Leidingorientatie");
        let mut aspects = vec![
            ori.clone(),
            st.aspect(of, "BreedteLeiding", format!("{:.0}", l.breedte)),
            st.aspect(of, "HoogteLeiding", format!("{:.0}", l.breedte)),
            st.aspect(of, "VormLeiding", "gwsw:Rond".into()),
            st.aspect(of, "MateriaalLeiding", format!("gwsw:{}", l.materiaal)),
            st.aspect(of, "LengteLeiding", format!("{:.2}", l.lengte)),
        ];
        aspects.push(st.status(of, l.ontwerp));
        let (bgp, enp) = (part(of, "BeginpuntLeiding"), part(of, "EindpuntLeiding"));
        let line = st.aspect(of, "Lijn", gml_line(&l.punten));
        st.add(&ori, "Leidingorientatie", &[("gwsw:hasAspect", line), ("gwsw:hasPart", format!("{bgp} , {enp}"))]);
        for (end, class, level, manhole, geschat) in [(&bgp, "BeginpuntLeiding", l.bob_van, l.van, l.geschat[0]), (&enp, "EindpuntLeiding", l.bob_naar, l.naar, l.geschat[1])] {
            let connection = ("gwsw:hasConnection", part(&o.putten[manhole].subject, "Putorientatie"));
            let Some(level) = level else {
                st.add(end, class, &[connection]);
                continue;
            };
            let bob = part(of, &format!("Bob{class}"));
            let mut pairs = vec![("gwsw:hasValue", format!("{level:.3}"))];
            let obtained = if l.ontwerp { Some("gwsw:Plan_Ontwerp") } else if geschat { Some("gwsw:Schatting") } else { None };
            if let Some(obtained) = obtained {
                let (how, way) = (part(of, &format!("Inwinning{class}")), part(of, &format!("WijzeVanInwinning{class}")));
                st.add(&way, "WijzeVanInwinning", &[("gwsw:hasReference", obtained.into())]);
                st.add(&how, "Inwinning", &[("gwsw:hasAspect", way)]);
                pairs.push(("gwsw:hasAspect", how));
            }
            st.add(&bob, &format!("Bob{class}"), &pairs);
            st.add(end, class, &[connection, ("gwsw:hasAspect", bob)]);
        }
        t.push_str(&format!(
            "{} a gwsw:{} ;\n    rdfs:label {} ;\n    gwsw:isPartOf {} ;\n    gwsw:hasAspect {} .\n{}\n",
            ttl_iri(&of.iri), l.klasse, ttl_str(&l.naam), ttl_iri(&o.stelsels[l.stelsel].iri), aspects.join(" ,\n        "), st.0
        ));
    }
    t
}

#[derive(Clone, Debug, PartialEq)]
enum Term {
    Iri(String),
    Blank(String),
    Lit(String),
}

struct Ttl<'a> {
    s: &'a [u8],
    i: usize,
    prefixes: std::collections::HashMap<String, String>,
    base: Option<String>,
    blank: usize,
    triples: Vec<(Term, String, Term)>,
}

impl<'a> Ttl<'a> {
    fn err(&self, what: &str) -> String {
        let line = self.s[..self.i.min(self.s.len())].iter().filter(|c| **c == b'\n').count() + 1;
        format!("Turtle, {} {line}: {what}", crate::lang::tr("regel", "line"))
    }

    fn ws(&mut self) {
        while self.i < self.s.len() {
            match self.s[self.i] {
                b' ' | b'\t' | b'\n' | b'\r' => self.i += 1,
                b'#' => {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> Result<(), String> {
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(self.err(&format!("'{}' {}", c as char, crate::lang::tr("verwacht", "expected"))))
        }
    }

    fn word(&mut self) -> String {
        self.ws();
        let start = self.i;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_whitespace() || matches!(c, b'<' | b'>' | b'"' | b'\'' | b'[' | b']' | b'(' | b')' | b';' | b',' | b'#') {
                break;
            }
            if c == b'.' && self.s.get(self.i + 1).is_none_or(|n| n.is_ascii_whitespace() || *n == b'#') {
                break;
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
    }

    fn iri_ref(&mut self) -> Result<String, String> {
        self.eat(b'<')?;
        let start = self.i;
        while self.i < self.s.len() && self.s[self.i] != b'>' {
            self.i += 1;
        }
        let v = String::from_utf8_lossy(&self.s[start..self.i]).into_owned();
        self.eat(b'>')?;
        Ok(match &self.base {
            Some(base) => resolve(base, &v),
            None => v,
        })
    }

    fn pname(&self, w: &str) -> Result<String, String> {
        let (p, local) = w.split_once(':').ok_or_else(|| self.err(&format!("{} '{w}'", crate::lang::tr("onbekende term", "unknown term"))))?;
        let ns = self.prefixes.get(p).ok_or_else(|| self.err(&format!("{} '{p}:'", crate::lang::tr("onbekend voorvoegsel", "unknown prefix"))))?;
        Ok(format!("{ns}{}", local.replace('\\', "")))
    }

    fn string(&mut self) -> Result<String, String> {
        let q = self.s[self.i];
        let long = self.s.get(self.i..self.i + 3) == Some(&[q, q, q][..]);
        self.i += if long { 3 } else { 1 };
        let mut out = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err(self.err(crate::lang::tr("tekst niet afgesloten", "unterminated string"))) };
            if c == q && (!long || self.s.get(self.i..self.i + 3) == Some(&[q, q, q][..])) {
                self.i += if long { 3 } else { 1 };
                break;
            }
            if c == b'\\' {
                let e = self.s.get(self.i + 1).copied().unwrap_or(b'\\');
                out.push(match e {
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'r' => b'\r',
                    other => other,
                });
                self.i += 2;
                continue;
            }
            out.push(c);
            self.i += 1;
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn object(&mut self) -> Result<Term, String> {
        match self.peek() {
            Some(b'<') => Ok(Term::Iri(self.iri_ref()?)),
            Some(b'[') => self.blank_list(),
            Some(b'"') | Some(b'\'') => {
                let v = self.string()?;
                if self.s.get(self.i..self.i + 2) == Some(&b"^^"[..]) {
                    self.i += 2;
                    if self.peek() == Some(b'<') {
                        self.iri_ref()?;
                    } else {
                        self.word();
                    }
                } else if self.s.get(self.i) == Some(&b'@') {
                    self.word();
                }
                Ok(Term::Lit(v))
            }
            Some(b'(') => Err(self.err(crate::lang::tr("collecties worden niet gelezen", "collections are not read"))),
            Some(_) => {
                let w = self.word();
                if w.is_empty() {
                    return Err(self.err(crate::lang::tr("term verwacht", "term expected")));
                }
                if let Some(b) = w.strip_prefix("_:") {
                    return Ok(Term::Blank(b.to_string()));
                }
                let first = w.as_bytes()[0];
                if first.is_ascii_digit() || first == b'-' || first == b'+' || first == b'.' || w == "true" || w == "false" {
                    return Ok(Term::Lit(w));
                }
                Ok(Term::Iri(self.pname(&w)?))
            }
            None => Err(self.err(crate::lang::tr("onverwacht einde", "unexpected end"))),
        }
    }

    fn verb(&mut self) -> Result<String, String> {
        if self.peek() == Some(b'<') {
            return self.iri_ref();
        }
        let w = self.word();
        if w == "a" {
            return Ok(RDF_TYPE.to_string());
        }
        self.pname(&w)
    }

    fn blank_list(&mut self) -> Result<Term, String> {
        self.eat(b'[')?;
        self.blank += 1;
        let b = Term::Blank(format!("b{}", self.blank));
        if self.peek() != Some(b']') {
            self.predicates(&b)?;
        }
        self.eat(b']')?;
        Ok(b)
    }

    fn predicates(&mut self, subject: &Term) -> Result<(), String> {
        loop {
            let p = self.verb()?;
            loop {
                let o = self.object()?;
                self.triples.push((subject.clone(), p.clone(), o));
                if self.peek() == Some(b',') {
                    self.i += 1;
                    continue;
                }
                break;
            }
            if self.peek() == Some(b';') {
                while self.peek() == Some(b';') {
                    self.i += 1;
                }
                if matches!(self.peek(), Some(b'.') | Some(b']') | None) {
                    return Ok(());
                }
                continue;
            }
            return Ok(());
        }
    }

    fn parse(mut self) -> Result<Vec<(Term, String, Term)>, String> {
        while let Some(c) = self.peek() {
            if c == b'@' || self.s[self.i..].starts_with(b"PREFIX") || self.s[self.i..].starts_with(b"BASE") {
                let kw = self.word();
                let kw = kw.trim_start_matches('@').to_ascii_lowercase();
                if kw == "prefix" {
                    let p = self.word();
                    let ns = self.iri_ref()?;
                    self.prefixes.insert(p.trim_end_matches(':').to_string(), ns);
                } else {
                    self.base = Some(self.iri_ref()?).filter(|b| absolute(b));
                }
                if self.peek() == Some(b'.') {
                    self.i += 1;
                }
                continue;
            }
            let subject = if c == b'[' { self.blank_list()? } else { self.object()? };
            if self.peek() != Some(b'.') {
                self.predicates(&subject)?;
            }
            self.eat(b'.')?;
        }
        Ok(self.triples)
    }
}

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";

fn parse_ttl(text: &str) -> Result<Vec<(Term, String, Term)>, String> {
    Ttl { s: text.as_bytes(), i: 0, prefixes: Default::default(), base: None, blank: 0, triples: Vec::new() }.parse()
}

pub fn absolute(iri: &str) -> bool {
    iri.split_once(':').is_some_and(|(scheme, _)| scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
}

pub fn resolve(base: &str, reference: &str) -> String {
    if absolute(reference) || !absolute(base) {
        return reference.to_string();
    }
    let base = base.split('#').next().unwrap_or(base);
    if reference.is_empty() || reference.starts_with('#') {
        return format!("{base}{reference}");
    }
    let (scheme, rest) = base.split_once(':').unwrap_or((base, ""));
    if reference.starts_with("//") {
        return format!("{scheme}:{reference}");
    }
    let (authority, path) = match rest.strip_prefix("//") {
        Some(a) => {
            let end = a.find(['/', '?']).unwrap_or(a.len());
            (&rest[..end + 2], &a[end..])
        }
        None => ("", rest),
    };
    let path = path.split('?').next().unwrap_or(path);
    if reference.starts_with('?') {
        return format!("{scheme}:{authority}{path}{reference}");
    }
    let merged = if reference.starts_with('/') {
        reference.to_string()
    } else {
        match path.rfind('/') {
            Some(i) => format!("{}{reference}", &path[..=i]),
            None if authority.is_empty() => reference.to_string(),
            None => format!("/{reference}"),
        }
    };
    format!("{scheme}:{authority}{}", without_dots(&merged))
}

fn without_dots(path: &str) -> String {
    let (path, tail) = path.split_at(path.find(['?', '#']).unwrap_or(path.len()));
    let segments: Vec<&str> = path.split('/').collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let last = i + 1 == segments.len();
        match *segment {
            "." => {}
            ".." => {
                if out.len() > 1 {
                    out.pop();
                }
            }
            s => out.push(s),
        }
        if last && matches!(*segment, "." | "..") {
            out.push("");
        }
    }
    format!("{}{tail}", out.join("/"))
}

fn gml_points(gml: &str) -> Vec<[f64; 2]> {
    let element = |tag: &str| -> Option<(String, String)> {
        for prefix in ["gml:", ""] {
            let open = format!("<{prefix}{tag}");
            let mut from = 0;
            while let Some(i) = gml[from..].find(&open) {
                let rest = &gml[from + i + open.len()..];
                if rest.starts_with([' ', '>', '\t', '\n', '\r']) {
                    let close = rest.find('>')?;
                    return Some((rest[..close].to_string(), rest[close + 1..].split('<').next()?.to_string()));
                }
                from += i + open.len();
            }
        }
        None
    };
    let (attrs, text, list) = match element("posList") {
        Some((a, t)) => (a, t, true),
        None => match element("pos") {
            Some((a, t)) => (a, t, false),
            None => return Vec::new(),
        },
    };
    let nums: Vec<f64> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let given = attrs.split("srsDimension=").nth(1).and_then(|r| r.trim_start_matches(['"', '\'']).split(['"', '\'']).next()).and_then(|d| d.parse::<usize>().ok());
    let dim = match (given, list) {
        (Some(d), _) => d.max(2),
        (None, true) => 2,
        (None, false) => nums.len().clamp(2, 3),
    };
    nums.chunks(dim).filter(|c| c.len() >= 2).map(|c| [c[0], c[1]]).collect()
}

fn designed_by_status(status: &str) -> Option<bool> {
    match status {
        "InOntwerp" | "InAanleg" => Some(true),
        "InGebruik" | "BuitenGebruik" => Some(false),
        _ => None,
    }
}

pub fn read_orox(text: &str) -> Result<Vec<(String, Vec<Feature>)>, String> {
    use serde_json::{json, Value};
    use std::collections::HashMap;
    let triples = parse_ttl(text)?;
    let key = |t: &Term| match t {
        Term::Iri(s) => format!("<{s}>"),
        Term::Blank(b) => format!("_:{b}"),
        Term::Lit(v) => v.clone(),
    };
    let mut out: HashMap<String, Vec<(String, Term)>> = HashMap::new();
    let mut inv: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (s, p, o) in &triples {
        out.entry(key(s)).or_default().push((p.clone(), o.clone()));
        if !matches!(o, Term::Lit(_)) {
            inv.entry(key(o)).or_default().push((p.clone(), key(s)));
        }
    }
    let local = |iri: &str| iri.rsplit(['/', '#']).next().unwrap_or(iri).to_string();
    let gp = |p: &str, name: &str| p.starts_with("http://data.gwsw.nl/") && p.rsplit('/').next() == Some(name);
    let types = |n: &str| -> Vec<String> { out.get(n).map(|v| v.iter().filter(|(p, _)| p == RDF_TYPE).filter_map(|(_, o)| if let Term::Iri(i) = o { Some(i.clone()) } else { None }).collect()).unwrap_or_default() };
    let is = |n: &str, class: &str| types(n).iter().any(|t| local(t) == class);
    let objs = |n: &str, p: &str| -> Vec<String> { out.get(n).map(|v| v.iter().filter(|(q, _)| gp(q, p)).map(|(_, o)| key(o)).collect()).unwrap_or_default() };
    let lit = |n: &str, p: &str| -> Option<String> { out.get(n).and_then(|v| v.iter().find(|(q, _)| q == p || gp(q, p)).and_then(|(_, o)| if let Term::Lit(l) = o { Some(l.clone()) } else { None })) };
    let aspect = |n: &str, class: &str| -> Option<Term> {
        objs(n, "hasAspect").into_iter().find(|a| is(a, class)).and_then(|a| out.get(&a).and_then(|v| v.iter().find(|(p, _)| gp(p, "hasValue") || gp(p, "hasReference")).map(|(_, o)| o.clone())))
    };
    let num = |t: Option<Term>| -> Option<f64> { match t { Some(Term::Lit(v)) => v.parse().ok(), _ => None } };
    let refer = |t: Option<Term>| -> Option<String> { match t { Some(Term::Iri(i)) => Some(i), Some(Term::Lit(v)) => Some(v), _ => None } };
    let label = |n: &str| lit(n, RDFS_LABEL);
    let stelsel = |n: &str| -> Option<String> {
        objs(n, "isPartOf").into_iter().chain(inv.get(n).map(|v| v.iter().filter(|(p, _)| gp(p, "hasPart")).map(|(_, s)| s.clone()).collect::<Vec<_>>()).unwrap_or_default()).find(|s| types(s).iter().any(|t| names_a_network(&local(t))))
    };
    let mut puts = Vec::new();
    let mut put_of_ori: HashMap<String, String> = HashMap::new();
    let mut pipes = Vec::new();
    for n in out.keys() {
        for a in objs(n, "hasAspect") {
            if is(&a, "Putorientatie") {
                put_of_ori.insert(a.clone(), n.clone());
                puts.push((n.clone(), a));
            } else if is(&a, "Leidingorientatie") {
                pipes.push((n.clone(), a));
            }
        }
    }
    puts.sort();
    pipes.sort();
    let subject = |n: &str| n.strip_prefix('<').and_then(|v| v.strip_suffix('>')).filter(|v| absolute(v)).map(str::to_string);
    let status = |n: &str| refer(aspect(n, "StatusFunctioneren")).map(|r| local(&r));
    let obtained = |level: &str| -> Option<String> {
        objs(level, "hasAspect").into_iter().filter(|a| is(a, "Inwinning")).find_map(|a| refer(aspect(&a, "WijzeVanInwinning"))).map(|r| local(&r))
    };
    let mut pipes_of: HashMap<String, Vec<Option<bool>>> = HashMap::new();
    let mut features_put = Vec::new();
    let mut put_keys = Vec::new();
    for (n, ori) in &puts {
        let gml = objs(ori, "hasAspect").into_iter().find(|a| is(a, "Punt")).and_then(|a| lit(&a, "hasValue"));
        let Some(p) = gml.as_deref().map(gml_points).and_then(|v| v.first().copied()) else { continue };
        let mut f = Feature { points: vec![p], ..Default::default() };
        let mut props = serde_json::Map::new();
        props.insert("naam".into(), json!(label(n).unwrap_or_default()));
        if let Some(t) = types(n).first() {
            props.insert("type".into(), json!(t));
        }
        if let Some(uri) = subject(n) {
            props.insert("uri".into(), json!(uri));
        }
        if let Some(s) = stelsel(n) {
            props.insert("stelsel".into(), json!(label(&s).unwrap_or_default()));
            if let Some(t) = types(&s).first() {
                props.insert("stelseltype".into(), json!(t));
            }
            if let Some(uri) = subject(&s) {
                props.insert("stelsel_uri".into(), json!(uri));
            }
        }
        if let Some(v) = status(n) {
            props.insert("status_functioneren".into(), json!(v));
        }
        let mv = objs(ori, "hasConnection").into_iter().find(|c| is(c, "Maaiveldorientatie")).and_then(|c| num(aspect(&c, "Maaiveldhoogte")));
        if let Some(z) = mv {
            props.insert("maaiveldhoogte".into(), json!(z));
        }
        for (k, class) in [("breedte_put", "BreedtePut"), ("lengte_put", "LengtePut"), ("hoogte_put", "HoogtePut")] {
            if let Some(v) = num(aspect(n, class)) {
                props.insert(k.into(), json!(v));
            }
        }
        for (k, class) in [("vorm_put", "VormPut"), ("materiaal_put", "MateriaalPut")] {
            if let Some(v) = refer(aspect(n, class)) {
                props.insert(k.into(), Value::String(v));
            }
        }
        f.props = props;
        features_put.push(f);
        put_keys.push(n.clone());
    }
    let mut features_pipe = Vec::new();
    for (n, ori) in &pipes {
        let gml = objs(ori, "hasAspect").into_iter().find(|a| is(a, "Lijn")).and_then(|a| lit(&a, "hasValue"));
        let pts = gml.as_deref().map(gml_points).unwrap_or_default();
        if pts.len() < 2 {
            continue;
        }
        let mut f = Feature { lines: vec![(pts, false)], ..Default::default() };
        let mut props = serde_json::Map::new();
        props.insert("naam".into(), json!(label(n).unwrap_or_default()));
        if let Some(t) = types(n).first() {
            props.insert("type".into(), json!(t));
        }
        if let Some(uri) = subject(n) {
            props.insert("uri".into(), json!(uri));
        }
        if let Some(s) = stelsel(n) {
            props.insert("stelsel".into(), json!(label(&s).unwrap_or_default()));
            if let Some(t) = types(&s).first() {
                props.insert("stelseltype".into(), json!(t));
            }
            if let Some(uri) = subject(&s) {
                props.insert("stelsel_uri".into(), json!(uri));
            }
        }
        let mut ways = Vec::new();
        let mut manholes = Vec::new();
        for part in objs(ori, "hasPart") {
            let (end, bob) = if is(&part, "BeginpuntLeiding") { ("beginpunt", "bob_beginpunt_leiding") } else if is(&part, "EindpuntLeiding") { ("eindpunt", "bob_eindpunt_leiding") } else { continue };
            let class = if end == "beginpunt" { "BobBeginpuntLeiding" } else { "BobEindpuntLeiding" };
            if let Some(v) = num(aspect(&part, class)) {
                props.insert(bob.into(), json!(v));
            }
            let here: Vec<String> = objs(&part, "hasAspect").into_iter().filter(|a| is(a, class)).filter_map(|a| obtained(&a)).collect();
            if !here.is_empty() {
                props.insert(if end == "beginpunt" { "wijze_inwinning_bob_begin" } else { "wijze_inwinning_bob_eind" }.into(), json!(here.join(",")));
            }
            ways.extend(here);
            if let Some(put) = objs(&part, "hasConnection").into_iter().find_map(|c| put_of_ori.get(&c).cloned()) {
                if let Some(name) = label(&put) {
                    props.insert(end.into(), json!(name));
                }
                if let Some(uri) = subject(&put) {
                    props.insert(if end == "beginpunt" { "uri_b" } else { "uri_e" }.into(), json!(uri));
                }
                manholes.push(put);
            }
        }
        ways.sort();
        ways.dedup();
        let own = status(n);
        let design = own.as_deref().and_then(designed_by_status).or_else(|| (!ways.is_empty()).then(|| ways.iter().all(|w| w == "Plan_Ontwerp")));
        if let Some(v) = own {
            props.insert("status_functioneren".into(), json!(v));
        }
        if !ways.is_empty() {
            props.insert("wijze_van_inwinning".into(), json!(ways.join(",")));
        }
        if let Some(d) = design {
            props.insert("ontwerp".into(), json!(if d { "ja" } else { "nee" }));
        }
        for put in manholes {
            pipes_of.entry(put).or_default().push(design);
        }
        for (k, class) in [("breedte_leiding", "BreedteLeiding"), ("hoogte_leiding", "HoogteLeiding"), ("lengte_leiding", "LengteLeiding")] {
            if let Some(v) = num(aspect(n, class)) {
                props.insert(k.into(), json!(v));
            }
        }
        if !props.contains_key("breedte_leiding") {
            if let Some(v) = num(aspect(n, "DiameterLeiding")) {
                props.insert("breedte_leiding".into(), json!(v));
            }
        }
        for (k, class) in [("materiaal_leiding", "MateriaalLeiding"), ("vorm_leiding", "VormLeiding")] {
            if let Some(v) = refer(aspect(n, class)) {
                props.insert(k.into(), Value::String(v));
            }
        }
        f.props = props;
        features_pipe.push(f);
    }
    for (f, n) in features_put.iter_mut().zip(&put_keys) {
        let stated: Vec<bool> = pipes_of.get(n).into_iter().flatten().flatten().copied().collect();
        let design = status(n).as_deref().and_then(designed_by_status).or_else(|| (!stated.is_empty()).then(|| stated.iter().all(|d| *d)));
        if let Some(d) = design {
            f.props.insert("ontwerp".into(), json!(if d { "ja" } else { "nee" }));
        }
    }
    if features_put.is_empty() && features_pipe.is_empty() {
        return Err(crate::lang::tr("geen GWSW-putten of -leidingen in het bestand (verwacht GWSW-OroX: Putorientatie / Leidingorientatie)", "no GWSW manholes or pipes in the file (expected GWSW-OroX: Putorientatie / Leidingorientatie)").into());
    }
    Ok(vec![("beheerleiding".to_string(), features_pipe), ("beheerput".to_string(), features_put)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(pairs: &[(&str, serde_json::Value)]) -> Feature {
        let mut f = Feature::default();
        for (k, v) in pairs {
            f.props.insert((*k).into(), v.clone());
        }
        f
    }

    #[test]
    fn pipes_map_to_the_most_specific_nlcs_object() {
        let f = feature(&[("type", "http://data.gwsw.nl/1.5/totaal/GemengdRiool".into()), ("materiaal_leiding", "http://data.gwsw.nl/1.5/totaal/Beton".into()), ("breedte_leiding", 800.into())]);
        let c = nlcs_candidates("beheerleiding", &f);
        assert_eq!(c[0], "GWA_RIOOLLEIDING_BETON_800");
        assert!(c.contains(&"GWA_RIOOLLEIDING".to_string()));
        let h = feature(&[("type", "Hemelwaterriool".into())]);
        assert_eq!(nlcs_candidates("beheerleiding", &h)[0], "HWA_RIOOLLEIDING");
        let p = feature(&[("type", "Drukleiding".into())]);
        assert_eq!(nlcs_candidates("beheerleiding", &p)[0], "PERSLEIDING");
        let egg = feature(&[("type", "GemengdRiool".into()), ("materiaal_leiding", "Beton".into()), ("vorm_leiding", "Eivormig".into()), ("breedte_leiding", 300.into()), ("hoogte_leiding", 450.into())]);
        assert_eq!(nlcs_object("beheerleiding", &egg).unwrap().name, "GWA_RIOOLLEIDING_BETON_EI_300X450");
        let put = feature(&[("type", "Inspectieput".into()), ("stelseltype", "Regenwaterstelsel".into())]);
        assert_eq!(nlcs_candidates("beheerput", &put)[0], "HWA_RIOOLPUT_INSPECTIEPUT");
    }

    #[test]
    fn orox_round_trip() {
        let id = |n: u128| Subject::of(uuid::Uuid::from_u128(n), None);
        let o = Orox {
            app: "Open Infra test".into(),
            datum: "2026-10-29".into(),
            stelsels: vec![OroxStelsel { iri: "urn:uuid:00000000-0000-0000-0000-000000000009".into(), klasse: "Vuilwaterstelsel".into(), label: "Riool 1".into() }],
            putten: vec![
                OroxPut { subject: id(1), naam: "P101".into(), klasse: "Inspectieput".into(), stelsel: 0, xy: [104900.0, 425300.0], maaiveld: Some(1.25), maat: Some([800.0, 0.0]), hoogte: Some(2150.0), materiaal: None, ontwerp: true },
                OroxPut { subject: id(2), naam: "P102".into(), klasse: "Inspectieput".into(), stelsel: 0, xy: [104945.2, 425300.0], maaiveld: Some(1.1), maat: None, hoogte: None, materiaal: None, ontwerp: true },
            ],
            leidingen: vec![OroxLeiding { subject: id(3), naam: "P101-P102".into(), klasse: "Vuilwaterriool".into(), stelsel: 0, van: 0, naar: 1, punten: vec![[104900.0, 425300.0], [104945.2, 425300.0]], breedte: 250.0, materiaal: "PVC".into(), lengte: 45.2, bob_van: Some(-0.9), bob_naar: Some(-1.081), ontwerp: true, geschat: [false; 2] }],
        };
        let ttl = write_orox(&o);
        assert!(ttl.contains("a gwsw:BobBeginpuntLeiding ;\n    gwsw:hasValue -0.900"), "{ttl}");
        let data = read_orox(&ttl).unwrap();
        let pipes = &data.iter().find(|(c, _)| c == "beheerleiding").unwrap().1;
        let puts = &data.iter().find(|(c, _)| c == "beheerput").unwrap().1;
        assert_eq!((pipes.len(), puts.len()), (1, 2));
        let p = &pipes[0].props;
        assert_eq!(p["naam"], "P101-P102");
        assert_eq!(p["beginpunt"], "P101");
        assert_eq!(p["eindpunt"], "P102");
        assert_eq!(p["bob_beginpunt_leiding"].as_f64(), Some(-0.9));
        assert_eq!(p["bob_eindpunt_leiding"].as_f64(), Some(-1.081));
        assert_eq!(p["breedte_leiding"].as_f64(), Some(250.0));
        assert_eq!(term(p.get("materiaal_leiding")), "PVC");
        assert_eq!(term(p.get("stelseltype")), "Vuilwaterstelsel");
        assert_eq!(pipes[0].lines[0].0[1], [104945.2, 425300.0]);
        assert_eq!(nlcs_candidates("beheerleiding", &pipes[0])[0], "DWA_RIOOLLEIDING_PVC_250");
        let put = puts.iter().find(|f| f.props["naam"] == "P101").unwrap();
        assert_eq!(put.props["maaiveldhoogte"].as_f64(), Some(1.25));
        assert_eq!(put.points[0], [104900.0, 425300.0]);
        assert_eq!(nlcs_candidates("beheerput", put)[0], "DWA_RIOOLPUT_INSPECTIEPUT");
        let unmeasured = puts.iter().find(|f| f.props["naam"] == "P102").unwrap();
        assert!(["breedte_put", "lengte_put", "vorm_put"].iter().all(|k| unmeasured.props.get(*k).is_none_or(|v| v.is_null())), "{:?}", unmeasured.props);
    }

    #[test]
    fn turtle_reader_takes_other_layouts() {
        let ttl = "@prefix gwsw: <http://data.gwsw.nl/1.6/totaal/> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
            PREFIX ex: <http://example.org/x#>\n\
            ex:p1 a gwsw:Inspectieput ; rdfs:label 'K1'@nl ; gwsw:isPartOf ex:n1 ; gwsw:hasAspect ex:o1 . # comment\n\
            ex:n1 a gwsw:Drukriolering ; rdfs:label 'Net 1' .\n\
            ex:o1 a gwsw:Putorientatie ; gwsw:hasAspect [ a gwsw:Punt ; gwsw:hasValue \"<gml:Point xmlns:gml='http://www.opengis.net/gml'><gml:pos>1.5 2.5 -1.0</gml:pos></gml:Point>\"^^<http://www.opengis.net/ont/geosparql#gmlLiteral> ] .";
        let data = read_orox(ttl).unwrap();
        let puts = &data[1].1;
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0].points[0], [1.5, 2.5]);
        assert_eq!(puts[0].props["naam"], "K1");
        assert_eq!(term(puts[0].props.get("stelseltype")), "Drukriolering");
    }

    #[test]
    fn only_a_stated_system_gives_a_system_layer() {
        for (collection, kind, network, wanted) in [
            ("beheerleiding", "GemengdRiool", "", "GWA_RIOOLLEIDING"),
            ("beheerleiding", "GemengdRiool", "Drukriolering", "GWA_RIOOLLEIDING"),
            ("beheerleiding", "Vuilwaterriool", "GemengdStelsel", "DWA_RIOOLLEIDING"),
            ("beheerleiding", "Infiltratieriool", "", "ITR_RIOOLLEIDING"),
            ("beheerleiding", "DIT_riool", "", "ITR_RIOOLLEIDING"),
            ("beheerleiding", "DT_riool", "", "DRAINAGE_TRANSPORTLEIDING"),
            ("beheerleiding", "Drukleiding", "", "PERSLEIDING"),
            ("beheerleiding", "VrijvervalRioolleiding", "Rioolstelsel", "OVERIG_RIOOLLEIDING"),
            ("beheerleiding", "VrijvervalRioolleiding", "GemengdStelsel", "GWA_RIOOLLEIDING"),
            ("beheerleiding", "Leidingsegment", "", "PERSLEIDING"),
            ("beheerleiding", "MechanischeTransportleiding", "GemengdStelsel", "PERSLEIDING"),
            ("beheerleiding", "VrijvervalLeidingsegment", "GemengdStelsel", "GWA_RIOOLLEIDING"),
            ("beheerleiding", "Duiker", "GemengdStelsel", "OVERIG_DUIKER"),
            ("beheerleiding", "Duiker", "", "OVERIG_DUIKER"),
            ("beheerleiding", "Mantelbuis", "", "OVERIG_MANTELBUIS"),
            ("beheerleiding", "Overstortleiding", "", "OVERIG_OVERSTORTLEIDING"),
            ("beheerleiding", "VrijvervalTransportleiding", "", "OVERIG_TRANSPORTLEIDING"),
            ("beheerleiding", "LozeLeiding", "", "OVERIG_LOZELEIDING"),
            ("beheerleiding", "VolgeschuimdeLeiding", "", "OVERIG_LOZELEIDING_VOLGESCHUIMD"),
            ("beheerput", "Inspectieput", "", "OVERIG_RIOOLPUT_INSPECTIE"),
            ("beheerput", "Inspectieput", "GemengdStelsel", "GWA_RIOOLPUT_INSPECTIEPUT"),
            ("beheerbouwwerk", "Uitlaatconstructie", "", "OVERIG_UITLAATCONSTRUCTIE"),
            ("beheerbouwwerk", "Rioolgemaal", "", "OVERIG_RIOOLPUT"),
            ("aansluitingpunt", "Straatkolk", "", "OVERIG"),
            ("aansluitingleiding", "Kolkaansluitleiding", "GemengdStelsel", "GWA_KOLKAANSLUITLEIDING"),
        ] {
            let f = feature(&[("type", format!("http://data.gwsw.nl/1.6/totaal/{kind}").into()), ("stelseltype", network.into())]);
            assert_eq!(nlcs_object(collection, &f).map(|o| o.name.as_str()), Some(wanted), "{collection} {kind} {network}");
        }
    }
}
