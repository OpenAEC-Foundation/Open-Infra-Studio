pub mod alignment;
pub mod corridor;
pub mod step;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};

use crate::civiel::as_profiel::{Alignment, Pvi, DESIGN_POINTS, POINTS_WITH_LENGTHS};
use crate::civiel::spoor::{CANT_APPLIED, CANT_GIVEN};
use crate::civiel::heights::{HeightReference, HeightReferences};
use crate::civiel::herkomst;
use crate::civiel::terrein::{overlap_within, surfaces_overlap, Tin};
use crate::gis::gwsw;
use crate::datum::Datum;
use crate::things::datums::{self, Converted};
use crate::gis::site::Site;
use crate::identity::{self, Identities};
use crate::library::infra::{host, Item};
use crate::nlcs::{self, LayerName};
use crate::profielkader::kind_of_label;
use crate::object_data::{pieces::cut_by_an_older_version, DrawingPoint};
use crate::things::views::ifc::{self as things_ifc, Measure, Plan, Solid};
use alignment::{HSeg, VKind, VSeg};
use step::{coord, coord_list, index_list, opt_text, real, refs, text, Id, Step};
use uuid::Uuid;

pub const SCHEMA: &str = "IFC4X3_ADD2";

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub only: Option<HashSet<Handle>>,
    pub no_texts: bool,
    pub things: bool,
    pub without_location: Option<String>,
}

pub struct Source<'a> {
    pub doc: &'a CadDocument,
    pub f: f64,
    pub site: Option<&'a Site>,
    pub name: String,
    pub drawing: Option<uuid::Uuid>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub path: PathBuf,
    pub classes: BTreeMap<String, usize>,
    pub skipped: BTreeMap<String, usize>,
    pub alignments: usize,
    pub instances: u64,
    pub crs: Option<String>,
    pub height_warning: Option<String>,
    pub superseded: BTreeSet<String>,
    pub identities: Vec<(Handle, String, ocs_plugin_api::host::ExtendedDataRecord)>,
    pub things: BTreeMap<String, usize>,
    pub without_body: BTreeMap<String, usize>,
    pub things_skipped: BTreeMap<String, usize>,
    pub datums: Vec<String>,
    pub left_out: Vec<String>,
    pub clipped_sewers: BTreeSet<String>,
    pub without_location: Option<String>,
    pub confirmed: Option<String>,
}

fn left_out(reason: &str) -> &str {
    let english = match reason {
        "lege mesh" => "empty mesh",
        "lege tekst" => "empty text",
        "kaartbeeld (raster)" => "map image (raster)",
        "arcering" => "hatch",
        "blokverwijzing" => "block reference",
        "maatvoering" => "dimension",
        "ander DWG-type" => "other DWG type",
        "tekst" => "text",
        "profiel- en dwarsprofielweergave" => "profile and cross section views",
        "tekenblad en profielkader" => "sheet and profile frame",
        "profieltype" => "cross section type",
        _ => reason,
    };
    crate::lang::tr(reason, english)
}

impl Report {
    pub fn objects(&self) -> usize {
        self.classes.values().sum()
    }

    pub fn summary(&self) -> String {
        let tr = crate::lang::tr;
        let classes: Vec<String> = self.classes.iter().map(|(k, v)| format!("{k} {v}")).collect();
        let mut s = format!(
            "IFC 4x3: {} {} ({}), {} {}, {} → {}",
            self.objects(),
            tr("objecten", "objects"),
            classes.join(", "),
            self.alignments,
            tr("as(sen)", "alignment(s)"),
            match &self.crs {
                Some(c) => format!("{} {c}", tr("georeferentie", "georeferenced in")),
                None if self.without_location.is_some() => tr("zonder georeferentie", "not georeferenced").to_string(),
                None => tr("zonder georeferentie (geen projectlocatie)", "not georeferenced (no project location)").to_string(),
            },
            self.path.display()
        );
        if !self.skipped.is_empty() {
            let sk: Vec<String> = self.skipped.iter().map(|(k, v)| format!("{} {v}", left_out(k))).collect();
            s.push_str(&format!("; {}: {}", tr("niet in IFC", "not in IFC"), sk.join(", ")));
        }
        let listed = |m: &BTreeMap<String, usize>| m.iter().map(|(k, v)| format!("{v} {k}")).collect::<Vec<_>>().join(", ");
        if !self.things.is_empty() {
            s.push_str(&format!("; {}: {}", tr("dingen", "things"), listed(&self.things)));
        }
        let flat: usize = self.without_body.values().sum();
        if flat > 0 {
            s.push_str(&format!(". {flat} {} {} {}", tr("van de", "of the"), self.things.values().sum::<usize>(), tr("dingen hebben alleen hun vorm in plan, geen 3D-lichaam", "things have only their plan shape, no 3D body")));
        }
        for (sentence, n) in &self.without_body {
            s.push_str(&format!(". {n}× {sentence}"));
        }
        if !self.things_skipped.is_empty() {
            s.push_str(&format!("; {}: {}", tr("dingen niet in IFC", "things not in IFC"), listed(&self.things_skipped)));
        }
        for sentence in self.datums.iter().chain(&self.left_out).chain(&self.confirmed).chain(&self.without_location) {
            s.push_str(&format!(". {sentence}"));
        }
        if !self.clipped_sewers.is_empty() {
            s.push_str(&format!(
                ". {} {}",
                self.clipped_sewers.len(),
                tr(
                    "afgeknipte rioolleiding(en) zonder 3D-lichaam: de BOB waar de leiding is afgeknipt is niet bekend. Vergroot het importgebied en lees de gegevens opnieuw in om de volledige leidingen te krijgen",
                    "clipped sewer pipe(s) without a 3D body: the invert where the pipe was clipped is not known. Enlarge the import area and import again to get the complete pipes"
                )
            ));
        }
        if let Some(warning) = &self.height_warning {
            s.push_str(&format!(". {warning}"));
        }
        if let Some(note) = crate::civiel::levering::left_out_note(&self.superseded.iter().cloned().collect::<Vec<_>>()) {
            s.push_str(&format!("; {note}"));
        }
        s
    }
}

pub fn write(src: &Source, opt: &Options, path: &Path) -> Result<Report, String> {
    let (mut report, file) = stage(src, opt, path)?;
    report.path = file.publish()?;
    Ok(report)
}

fn stage(src: &Source, opt: &Options, path: &Path) -> Result<(Report, crate::output::Complete), String> {
    let mut report = Report { path: path.to_path_buf(), ..Report::default() };
    let out = export(src, opt, crate::output::create(path)?, &mut report).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((report, out.complete()?))
}

pub fn export<W: Write>(src: &Source, opt: &Options, out: W, report: &mut Report) -> io::Result<W> {
    let plan = opt.things && src.doc.model_space_entities().any(|e| crate::things::record::carried_by(e));
    let mut x = Exporter::new(src, src.site.filter(|_| opt.without_location.is_none()), out, plan)?;
    report.without_location = opt.without_location.clone();
    x.run(opt, report)?;
    report.instances = x.step.count();
    x.step.finish()
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub f: f64,
    pub dx: f64,
    pub dy: f64,
}

impl Frame {
    pub fn new(f: f64, site: Option<&Site>) -> (Frame, [f64; 2]) {
        let f = if f > 0.0 { f } else { 1.0 };
        match site {
            Some(s) => {
                let o = s.from_drawing([0.0, 0.0], f);
                let base = [s.origin_e, s.origin_n];
                let unit = s.drawing_metres_per_unit();
                (Frame { f, dx: (o[0] - base[0]) * unit, dy: (o[1] - base[1]) * unit }, base)
            }
            None => (Frame { f, dx: 0.0, dy: 0.0 }, [0.0, 0.0]),
        }
    }

    pub fn p(&self, x: f64, y: f64, z: f64) -> [f64; 3] {
        [x / self.f + self.dx, y / self.f + self.dy, z / self.f]
    }
}

#[derive(Clone, Debug)]
enum Geo {
    Mesh { verts: Vec<[f64; 3]>, tris: Vec<[usize; 3]> },
    Curve { pts: Vec<[f64; 3]>, mids: Vec<Option<[f64; 3]>>, closed: bool },
    Point([f64; 2], Option<f64>),
    Text { at: [f64; 3], value: String, rotation: f64 },
}

impl Geo {
    fn point([x, y, z]: [f64; 3]) -> Self {
        Self::Point([x, y], Some(z))
    }

    fn bbox(&self) -> [f64; 4] {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut add = |p: &[f64]| {
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        };
        match self {
            Geo::Mesh { verts, .. } => verts.iter().for_each(|p| add(p)),
            Geo::Curve { pts, mids, .. } => {
                pts.iter().chain(mids.iter().flatten()).for_each(|p| add(p));
            }
            Geo::Point(p, _) => add(p),
            Geo::Text { at, .. } => add(at),
        }
        b
    }

    fn is_3d(&self) -> bool {
        match self {
            Geo::Curve { pts, mids, .. } => pts.iter().chain(mids.iter().flatten()).any(|p| p[2].abs() > 1e-9),
            Geo::Mesh { verts, .. } => verts.iter().any(|p| p[2].abs() > 1e-9),
            _ => true,
        }
    }
}

fn body_kind(kinds: &[&'static str]) -> &'static str {
    match kinds.split_first() {
        Some((first, rest)) if rest.iter().all(|k| k == first) => first,
        Some(_) => "SolidModel",
        None => "CSG",
    }
}

fn mesh(verts: Vec<[f64; 3]>, faces: impl IntoIterator<Item = Vec<usize>>) -> Result<Geo, &'static str> {
    let n = verts.len();
    let mut tris = Vec::new();
    for f in faces {
        if f.len() < 3 || f.iter().any(|i| *i >= n) {
            continue;
        }
        for k in 1..f.len() - 1 {
            let t = [f[0], f[k], f[k + 1]];
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                tris.push(t);
            }
        }
    }
    if tris.is_empty() {
        return Err("lege mesh");
    }
    Ok(Geo::Mesh { verts, tris })
}

fn bulge_curve(v: &[([f64; 3], f64)], closed: bool) -> Result<Geo, &'static str> {
    if v.len() < 2 {
        return Err(crate::lang::tr("lege lijn", "empty line"));
    }
    let pts: Vec<[f64; 3]> = v.iter().map(|(p, _)| *p).collect();
    let n = if closed { v.len() } else { v.len() - 1 };
    let mids = (0..n)
        .map(|i| {
            let (a, b) = (v[i].0, v[(i + 1) % v.len()].0);
            let bulge = v[i].1;
            (bulge.abs() > 1e-9).then(|| {
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                [(a[0] + b[0]) / 2.0 + bulge * dy / 2.0, (a[1] + b[1]) / 2.0 - bulge * dx / 2.0, (a[2] + b[2]) / 2.0]
            })
        })
        .collect();
    Ok(Geo::Curve { pts, mids, closed })
}

fn polyline(pts: Vec<[f64; 3]>, closed: bool) -> Result<Geo, &'static str> {
    if pts.len() < 2 {
        return Err(crate::lang::tr("lege lijn", "empty line"));
    }
    let n = if closed { pts.len() } else { pts.len() - 1 };
    Ok(Geo::Curve { pts, mids: vec![None; n], closed })
}

fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' => {}
            '\\' => match chars.next() {
                Some('P') | Some('n') => out.push(' '),
                Some('~') => out.push(' '),
                Some('\\') => out.push('\\'),
                Some('{') => out.push('{'),
                Some('}') => out.push('}'),
                Some(_) => {
                    for d in chars.by_ref() {
                        if d == ';' {
                            break;
                        }
                    }
                }
                None => {}
            },
            _ => out.push(c),
        }
    }
    out.trim().to_string()
}

fn geometry(e: &EntityType, fr: &Frame) -> Result<Geo, &'static str> {
    let p = |v: &ocs_plugin_api::host::codec::Vector3| fr.p(v.x, v.y, v.z);
    let or_line = |g: Result<Geo, &'static str>, verts: Vec<[f64; 3]>| match g {
        Err(_) if verts.len() >= 2 => polyline(verts, false),
        other => other,
    };
    match e {
        EntityType::Mesh(m) => {
            let verts: Vec<[f64; 3]> = m.vertices.iter().map(p).collect();
            or_line(mesh(verts.clone(), m.faces.iter().map(|f| f.vertices.clone())), verts)
        }
        EntityType::PolyfaceMesh(m) => {
            let verts: Vec<[f64; 3]> = m.vertices.iter().map(|v| p(&v.location)).collect();
            let faces = m.faces.iter().map(|f| [f.index1, f.index2, f.index3, f.index4].iter().filter(|i| **i != 0).map(|i| i.unsigned_abs() as usize - 1).collect());
            or_line(mesh(verts.clone(), faces), verts)
        }
        EntityType::Face3D(f) => {
            let mut c = vec![p(&f.first_corner), p(&f.second_corner), p(&f.third_corner)];
            let d = p(&f.fourth_corner);
            if (0..3).any(|k| (d[k] - c[2][k]).abs() > 1e-9) {
                c.push(d);
            }
            let face: Vec<usize> = (0..c.len()).collect();
            mesh(c, [face])
        }
        EntityType::Solid(s) => {
            let c = vec![p(&s.first_corner), p(&s.second_corner), p(&s.fourth_corner), p(&s.third_corner)];
            mesh(c, [vec![0, 1, 2, 3]])
        }
        EntityType::Line(l) => polyline(vec![p(&l.start), p(&l.end)], false),
        EntityType::Arc(a) => {
            let mut sweep = a.end_angle - a.start_angle;
            if sweep <= 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let at = |t: f64| fr.p(a.center.x + a.radius * t.cos(), a.center.y + a.radius * t.sin(), a.center.z);
            Ok(Geo::Curve { pts: vec![at(a.start_angle), at(a.end_angle)], mids: vec![Some(at(a.start_angle + sweep / 2.0))], closed: false })
        }
        EntityType::Circle(c) => {
            let at = |t: f64| fr.p(c.center.x + c.radius * t.cos(), c.center.y + c.radius * t.sin(), c.center.z);
            use std::f64::consts::{FRAC_PI_2, PI};
            Ok(Geo::Curve { pts: vec![at(0.0), at(PI)], mids: vec![Some(at(FRAC_PI_2)), Some(at(PI + FRAC_PI_2))], closed: true })
        }
        EntityType::LwPolyline(l) => {
            let v: Vec<([f64; 3], f64)> = l.vertices.iter().map(|v| (fr.p(v.location.x, v.location.y, l.elevation), v.bulge)).collect();
            bulge_curve(&v, l.is_closed)
        }
        EntityType::Polyline2D(pl) => {
            let v: Vec<([f64; 3], f64)> = pl.vertices.iter().map(|v| (p(&v.location), v.bulge)).collect();
            bulge_curve(&v, pl.flags.is_closed())
        }
        EntityType::Polyline3D(pl) => polyline(pl.vertices.iter().map(|v| p(&v.position)).collect(), pl.flags.closed),
        EntityType::Spline(s) => {
            let src = if s.fit_points.len() >= 2 { &s.fit_points } else { &s.control_points };
            polyline(src.iter().map(p).collect(), false)
        }
        EntityType::Ellipse(el) => {
            let (mx, my) = (el.major_axis.x, el.major_axis.y);
            let (nx, ny) = (-my * el.minor_axis_ratio, mx * el.minor_axis_ratio);
            let mut t1 = el.end_parameter;
            if t1 <= el.start_parameter {
                t1 += std::f64::consts::TAU;
            }
            let full = (t1 - el.start_parameter - std::f64::consts::TAU).abs() < 1e-9;
            let steps = 48;
            let pts = (0..=steps)
                .take(if full { steps } else { steps + 1 })
                .map(|i| {
                    let t = el.start_parameter + (t1 - el.start_parameter) * i as f64 / steps as f64;
                    fr.p(el.center.x + mx * t.cos() + nx * t.sin(), el.center.y + my * t.cos() + ny * t.sin(), el.center.z)
                })
                .collect();
            polyline(pts, full)
        }
        EntityType::Point(pt) => {
            let [x, y, _] = p(&pt.location);
            let height = DrawingPoint::read(e).and_then(|point| point.height_m(fr.f));
            Ok(Geo::Point([x, y], height))
        }
        EntityType::Text(t) => {
            let value = t.value.trim().to_string();
            if value.is_empty() {
                return Err("lege tekst");
            }
            Ok(Geo::Text { at: p(&crate::emit::text_anchor(t)), value, rotation: t.rotation })
        }
        EntityType::MText(t) => {
            let value = plain(&t.value);
            if value.is_empty() {
                return Err("lege tekst");
            }
            Ok(Geo::Text { at: p(&t.insertion_point), value, rotation: t.rotation })
        }
        EntityType::RasterImage(_) => Err("kaartbeeld (raster)"),
        EntityType::Hatch(_) => Err("arcering"),
        EntityType::Insert(i) if crate::civiel::data_value(e, "code").is_some() || crate::basisdata::is_imported_symbol(&i.block_name) => Ok(Geo::point(p(&i.insert_point))),
        EntityType::Insert(_) => Err("blokverwijzing"),
        EntityType::Viewport(_) => Err("viewport"),
        EntityType::Dimension(_) => Err("maatvoering"),
        _ => Err("ander DWG-type"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Element,
    Terrain,
    Building,
    Stratum,
    Axis,
}

#[derive(Clone, Debug, PartialEq)]
struct Class {
    ifc: &'static str,
    predefined: Option<&'static str>,
    object_type: Option<String>,
    role: Role,
}

fn class(ifc: &'static str, predefined: Option<&'static str>, object_type: Option<String>) -> Class {
    Class { ifc, predefined, object_type, role: Role::Element }
}

fn annotation(kind: &'static str, object_type: Option<String>) -> Class {
    class("IfcAnnotation", Some(kind), object_type)
}

type Data = Vec<(String, String)>;

const LONGEST_LABEL: usize = 255;

fn attributes(data: BTreeMap<String, String>) -> Data {
    data.into_iter()
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

fn get<'a>(d: &'a Data, key: &str) -> Option<&'a str> {
    d.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
}

fn without_cut_lists(data: &Data) -> Data {
    let list_of = |key: &str| [DESIGN_POINTS, POINTS_WITH_LENGTHS, CANT_GIVEN, CANT_APPLIED].into_iter().find(|list| key.strip_prefix(list).is_some_and(|rest| rest.is_empty() || rest.starts_with('#')));
    let cut: HashSet<&str> = data.iter().filter_map(|(k, v)| list_of(k).filter(|list| k != list || cut_by_an_older_version(list, v))).collect();
    data.iter().filter(|(k, _)| list_of(k).is_none_or(|list| !cut.contains(list))).cloned().collect()
}

fn shown(d: &Data, key: &str) -> Option<String> {
    let object = if get(d, "corridor").is_some() { "corridor" } else { key };
    get(d, key).map(|v| crate::lang::shown_name(object, key, v).into_owned())
}

fn road_of(d: &Data) -> Option<String> {
    match (get(d, "corridor"), get(d, "as_handle")) {
        (Some(c), Some(axis)) => Some(format!("{c} #{}", axis.to_ascii_uppercase())),
        (Some(c), None) => Some(c.to_string()),
        (None, _) => get(d, "kruispunt").or_else(|| get(d, "rotonde")).map(str::to_string),
    }
}

fn road_name(road: &str) -> String {
    let stored = crate::civiel::corridor::from_index_key(road).0.to_string();
    ["kruispunt", "rotonde"].iter().fold(stored, |name, kind| crate::lang::shown_name(kind, kind, &name).into_owned())
}

fn unstated(layer: &str, d: &Data) -> gwsw::Unstated {
    gwsw::Unstated::by_source(layer, |k| get(d, k).map(str::to_string))
}

fn sewer_props(layer: &str, d: &Data) -> Data {
    let unstated = unstated(layer, d);
    let pick = |keys: &[&str]| keys.iter().find_map(|k| get(d, k)).map(str::to_string);
    let mut out = Data::new();
    for (name, keys) in [
        ("InvertLevelStart", &["bob_van", "bob_beginpunt_leiding"][..]),
        ("InvertLevelEnd", &["bob_naar", "bob_eindpunt_leiding"]),
        ("NominalDiameter", &["diameter", "breedte_leiding"]),
        ("InnerDiameter", &["binnendiameter"]),
        ("WallThickness", &["wanddikte"]),
        ("Material", &["materiaal", "materiaal_leiding"]),
        ("Length", &["lengte", "lengte_leiding"]),
        ("Slope", &["verhang"]),
        ("System", &["stelsel", "stelseltype"]),
        ("FromManhole", &["van", "beginpunt"]),
        ("ToManhole", &["naar", "eindpunt"]),
        ("ManholeNumber", &["put"]),
        ("GroundLevel", &["maaiveld", "maaiveldhoogte"]),
        ("GroundEstimateDistanceMetres", &["maaiveld_schatting_m"]),
        ("BottomLevel", &["bob_laagst"]),
        ("Depth", &["diepte"]),
        ("ManholeSize", &["afmeting", "breedte_put"]),
    ] {
        let unsaid = match name {
            "System" if unstated.system => Some(gwsw::SYSTEM_NOT_GIVEN),
            "ManholeSize" if unstated.size => Some(gwsw::SIZE_NOT_GIVEN),
            _ => None,
        };
        if let Some(v) = unsaid.map(|words| gwsw::told(words).to_string()).or_else(|| pick(keys)) {
            out.push((name.to_string(), v));
        }
    }
    for (name, key) in [("InvertLevelStartEstimated", "bob_van_geschat"), ("InvertLevelEndEstimated", "bob_naar_geschat"), ("BottomLevelEstimated", "bob_laagst_geschat")] {
        if get(d, key) == Some("ja") {
            out.push((name.to_string(), "TRUE".into()));
        }
    }
    if out.iter().any(|(k, _)| k.starts_with("InvertLevel") || k == "BottomLevel" || (k == "GroundLevel" && get(d, "rol") == Some("put"))) { out } else { Data::new() }
}

fn klic(o: &str, ot: Option<String>, symbol: bool) -> Class {
    let electric = o.starts_with("ET_") || o.starts_with("DATA_");
    if o.contains("BRANDHYDRANT") && symbol {
        return class("IfcFireSuppressionTerminal", Some("FIREHYDRANT"), ot);
    }
    if o.contains("STRAATPOT") {
        return class("IfcPipeFitting", Some("NOTDEFINED"), ot);
    }
    if o.contains("MANTELBUIS") || o.contains("KABELBED") {
        return class("IfcCableCarrierSegment", Some("CONDUITSEGMENT"), ot);
    }
    if o.contains("HULPSTUK") {
        return if electric { class("IfcCableFitting", Some("NOTDEFINED"), ot) } else { class("IfcPipeFitting", Some("NOTDEFINED"), ot) };
    }
    if electric {
        return class("IfcCableSegment", Some(if o.starts_with("DATA_") { "NOTDEFINED" } else { "CABLESEGMENT" }), ot);
    }
    class("IfcPipeSegment", Some("NOTDEFINED"), ot)
}

fn library_class(fallback: Class, item: &Item) -> Class {
    if fallback.ifc != "IfcPipeSegment" || item.kind == "line" {
        return fallback;
    }
    let name = Some(item.name().to_owned());
    match item.shape.as_str() {
        "valve" => class("IfcValve", Some("ISOLATING"), name),
        "check" => class("IfcValve", Some("CHECK"), name),
        "vent" => class("IfcValve", Some("AIRRELEASE"), name),
        "bend" => class("IfcPipeFitting", Some("BEND"), name),
        "tee" => class("IfcPipeFitting", Some("JUNCTION"), name),
        "reducer" => class("IfcPipeFitting", Some("TRANSITION"), name),
        "chamber" => class("IfcDistributionChamberElement", Some("NOTDEFINED"), name),
        _ => class("IfcCivilElement", None, name),
    }
}

fn classify(ln: Option<&LayerName>, layer: &str, data: &Data, geo: &Geo) -> Result<Class, &'static str> {
    let is_mesh = matches!(geo, Geo::Mesh { .. });
    if matches!(geo, Geo::Text { .. }) {
        return Ok(annotation("TEXT", None));
    }
    if get(data, "bron") == Some("waterpeil") {
        return Ok(Class { role: Role::Terrain, ..class("IfcGeographicElement", Some("USERDEFINED"), Some("Waterpeil".into())) });
    }
    for (key, what) in [("stroomgebied", "Stroomgebied"), ("plas", "Plas"), ("waterdruppel", "Waterdruppel"), ("vak", "Parkeervak")] {
        if get(data, key).is_some() && ln.is_none() {
            return Ok(annotation("USERDEFINED", Some(what.into())));
        }
    }
    let Some(ln) = ln else {
        let ot = Some(layer.to_string());
        return Ok(if is_mesh { class("IfcBuildingElementProxy", Some("USERDEFINED"), ot) } else { annotation("USERDEFINED", ot) });
    };
    let (g, o) = (ln.group.as_str(), ln.object.as_str());
    let ot = Some(nlcs::humanize(o));
    match ln.element.as_str() {
        "T" => return Ok(annotation("TEXT", ot)),
        "M" => return Ok(annotation("DIMENSION", ot)),
        "L" => return Ok(annotation("LEADER", ot)),
        "A" => return Err("arcering"),
        _ => {}
    }
    let generic = |ot: Option<String>| if is_mesh { class("IfcBuildingElementProxy", Some("USERDEFINED"), ot) } else { annotation("USERDEFINED", ot) };
    Ok(match g {
        "AL" if o == "VERWIJZING_DOORSNEDE" => annotation("USERDEFINED", ot),
        "AL" => return Err("tekenblad en profielkader"),
        "AM" if o.starts_with("AS")
            && !is_mesh
            && matches!(geo, Geo::Curve { .. })
            && ln.element == "G"
            && ["verschuiving_m", "corridor"].iter().all(|k| get(data, k).is_none())
            && kind_of_label(|key| get(data, key)).is_none() =>
        {
            Class { role: Role::Axis, ..class("IfcAlignment", None, ot) }
        }
        "AM" | "ZZ" | "KG" => annotation("USERDEFINED", ot),
        "OG" => match o {
            "TRIANGULATIE" | "DTM" => Class { role: Role::Terrain, ..class("IfcGeographicElement", Some("TERRAIN"), ot) },
            _ if o.starts_with("HOOGTELIJN") => annotation("CONTOURLINE", ot),
            "HOOGTEPUNT" => annotation("SURVEY", ot),
            _ if o.starts_with("WATER") => class("IfcGeographicElement", Some("USERDEFINED"), ot),
            _ if o.starts_with("TERREIN") => class("IfcGeographicElement", Some("TERRAIN"), ot),
            "WEG" => class("IfcPavement", Some("NOTDEFINED"), ot),
            "BEBOUWING_HOOFDGEBOUW" | "BEBOUWING_OVERBOUWING" if is_mesh && get(data, "identificatie").is_some() => Class { role: Role::Building, ..class("IfcBuilding", None, ot) },
            "BEBOUWING" => Class { role: Role::Building, ..class("IfcBuilding", None, ot) },
            _ if o.starts_with("BEBOUWING") => class("IfcBuildingElementProxy", Some("USERDEFINED"), ot),
            _ if is_mesh => class("IfcGeographicElement", Some("USERDEFINED"), ot),
            _ => annotation("USERDEFINED", ot),
        },
        "VH" if is_mesh && get(data, "laag").is_some() => {
            class("IfcCourse", Some(if get(data, "rol") == Some("verharding") { "PAVEMENT" } else { "USERDEFINED" }), get(data, "laag").map(str::to_string))
        }
        "VH" | "GW" if is_mesh && get(data, "oppervlak").is_some() => Class { role: Role::Terrain, ..class("IfcGeographicElement", Some("USERDEFINED"), shown(data, "oppervlak")) },
        "GW" if o.starts_with("WATERGANG") && (is_mesh || road_of(data).is_some()) => class("IfcGeographicElement", Some("USERDEFINED"), ot),
        "VH" => match o {
            _ if o.starts_with("ONVERHARD") => class("IfcGeographicElement", Some("TERRAIN"), ot),
            _ if o.starts_with("KANTOPSLUITING") => class("IfcKerb", Some("NOTDEFINED"), ot),
            "ROOSTER" => class("IfcCivilElement", None, ot),
            _ if o.contains("ASFALT") => class("IfcPavement", Some("FLEXIBLE"), ot),
            _ if o.contains("BETON") && o.starts_with("GESLOTEN") => class("IfcPavement", Some("RIGID"), ot),
            _ => class("IfcPavement", Some("NOTDEFINED"), ot),
        },
        "GR" => class("IfcGeographicElement", Some("VEGETATION"), ot),
        "WH" | "OB" => class("IfcGeographicElement", Some("USERDEFINED"), ot),
        "KL" => klic(o, ot, ln.element == "S"),
        "RI" => match o {
            _ if o.contains("STROMINGSRICHTING") => annotation("SYMBOL", ot),
            "OVERIG" if get(data, "type").is_some_and(|kind| kind.to_ascii_lowercase().contains("kolk")) => class("IfcDistributionChamberElement", Some("SUMP"), ot),
            _ if o.contains("PUT") => class("IfcDistributionChamberElement", Some("MANHOLE"), ot),
            _ if o.contains("KOLK") => class("IfcDistributionChamberElement", Some("SUMP"), ot),
            _ if o.contains("GOOT") => class("IfcPipeSegment", Some("GUTTER"), ot),
            _ => class("IfcPipeSegment", Some("NOTDEFINED"), ot),
        },
        "MO" if o.starts_with("ONDERZOEK_") && is_mesh => Class { role: Role::Stratum, ..class("IfcGeotechnicalStratum", Some("SOLID"), ot) },
        "MO" => annotation(if ln.element == "S" { "SYMBOL" } else { "USERDEFINED" }, ot),
        "KW" if o == "ZICHTRUIMTE" => annotation("USERDEFINED", ot),
        "KW" => class("IfcCivilElement", None, ot),
        "GW" => match o {
            _ if o.starts_with("ONTGRAVING") => class("IfcEarthworksCut", Some("EXCAVATION"), ot),
            _ if o.starts_with("OPHOGING") => class("IfcEarthworksFill", Some("EMBANKMENT"), ot),
            _ if is_mesh => class("IfcEarthworksFill", Some("USERDEFINED"), ot),
            _ => annotation("USERDEFINED", ot),
        },
        "IE" => match o {
            _ if o.contains("HEKWERK") => class("IfcRailing", Some("FENCE"), ot),
            _ if o.starts_with("BALUSTRADE") => class("IfcRailing", Some("BALUSTRADE"), ot),
            _ if o.contains("MUUR") => class("IfcWall", Some("NOTDEFINED"), ot),
            _ => class("IfcCivilElement", None, ot),
        },
        "BV" => class("IfcRailing", Some("GUARDRAIL"), ot),
        "GK" => class("IfcWall", Some("RETAININGWALL"), ot),
        "VW" | "VV" if o.contains("MARKERING") => class("IfcSurfaceFeature", Some("PAVEMENTSURFACEMARKING"), ot),
        "VW" | "VV" if o.contains("BORD") => class("IfcSign", Some("NOTDEFINED"), ot),
        "VW" | "VV" | "OV" | "IW" | "IV" | "FV" => class("IfcCivilElement", None, ot),
        _ => generic(ot),
    })
}

fn tail(ifc: &str) -> (bool, bool) {
    match ifc {
        "IfcAnnotation" => (false, true),
        "IfcCivilElement" | "IfcBorehole" | "IfcBuiltElement" | "IfcFurnishingElement" => (true, false),
        _ => (true, true),
    }
}

fn facility(ifc: &str, predefined: &str) -> Option<String> {
    match ifc {
        "IfcBuilding" => Some("$,.ELEMENT.,$,$,$".into()),
        "IfcBridge" | "IfcRoad" | "IfcRailway" | "IfcMarineFacility" => Some(format!("$,.ELEMENT.,{predefined}")),
        _ => None,
    }
}

#[derive(Default)]
struct Merged {
    verts: Vec<[f64; 3]>,
    tris: Vec<[usize; 3]>,
    face_colour: Vec<usize>,
    colours: Vec<(u8, u8, u8)>,
    index: HashMap<(i64, i64, i64), usize>,
    colour_index: HashMap<(u8, u8, u8), usize>,
}

impl Merged {
    fn add(&mut self, verts: &[[f64; 3]], tris: &[[usize; 3]], rgb: (u8, u8, u8)) {
        let c = *self.colour_index.entry(rgb).or_insert_with(|| {
            self.colours.push(rgb);
            self.colours.len() - 1
        });
        let ids: Vec<usize> = verts
            .iter()
            .map(|p| {
                let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
                *self.index.entry(key).or_insert_with(|| {
                    self.verts.push(*p);
                    self.verts.len() - 1
                })
            })
            .collect();
        for t in tris {
            let t = [ids[t[0]], ids[t[1]], ids[t[2]]];
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                self.tris.push(t);
                self.face_colour.push(c);
            }
        }
    }
}

struct Group {
    object: Uuid,
    class: Class,
    name: String,
    handles: Vec<Handle>,
    layer: String,
    ln: Option<LayerName>,
    data: Data,
    reps: BTreeMap<(&'static str, &'static str), Vec<Id>>,
    merged: Option<Merged>,
    parent: Option<String>,
    road: Option<String>,
    bbox: [f64; 4],
}

struct Common {
    world: Id,
    z_axis: Id,
    identity2: Id,
    line2: Id,
    model: Id,
    body: Id,
    axis: Id,
    footprint: Id,
    annotation: Id,
    reference: Id,
    placement: Id,
    metre: Id,
    plan: Option<Plan2D>,
}

#[derive(Clone, Copy)]
struct Plan2D {
    footprint: Id,
    axis: Id,
    reference: Id,
}

struct Exporter<'a, W: Write> {
    src: &'a Source<'a>,
    location: Option<&'a Site>,
    step: Step<W>,
    fr: Frame,
    base: [f64; 2],
    ids: Identities,
    guids: HashSet<Uuid>,
    exported: Vec<Handle>,
    c: Common,
    surface_styles: HashMap<(u8, u8, u8, u8), Id>,
    curve_styles: HashMap<(u8, u8, u8), Id>,
    layer_colours: HashMap<String, (u8, u8, u8)>,
    layer_items: BTreeMap<String, Vec<Id>>,
    standing: BTreeMap<String, (Id, Vec<Id>)>,
    project: Id,
    site: Id,
}

fn is_line_index(mids: &[Option<[f64; 3]>]) -> bool {
    mids.iter().all(Option::is_none)
}

impl<'a, W: Write> Exporter<'a, W> {
    fn new(src: &'a Source<'a>, location: Option<&'a Site>, out: W, plan: bool) -> io::Result<Self> {
        let (fr, base) = Frame::new(src.f, location);
        let time = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let system = format!("Open Infra Studio {}", env!("CARGO_PKG_VERSION"));
        let mut step = Step::new(out, "Alignment-basedReferenceView", &src.name, &time, "", "OpenAEC Foundation", &system, SCHEMA)?;
        let origin3 = step.add("IFCCARTESIANPOINT", "(0.,0.,0.)")?;
        let z_axis = step.add("IFCDIRECTION", "(0.,0.,1.)")?;
        let x_axis = step.add("IFCDIRECTION", "(1.,0.,0.)")?;
        let world = step.add("IFCAXIS2PLACEMENT3D", &format!("{origin3},{z_axis},{x_axis}"))?;
        let origin2 = step.add("IFCCARTESIANPOINT", "(0.,0.)")?;
        let x_axis2 = step.add("IFCDIRECTION", "(1.,0.)")?;
        let identity2 = step.add("IFCAXIS2PLACEMENT2D", &format!("{origin2},{x_axis2}"))?;
        let north = step.add("IFCDIRECTION", "(0.,1.)")?;
        let unit_vector = step.add("IFCVECTOR", &format!("{x_axis2},1."))?;
        let line2 = step.add("IFCLINE", &format!("{origin2},{unit_vector}"))?;
        let model = step.add("IFCGEOMETRICREPRESENTATIONCONTEXT", &format!("$,'Model',3,1.E-05,{world},{north}"))?;
        let sub = |step: &mut Step<W>, id: &str, kind: &str, view: &str| step.add("IFCGEOMETRICREPRESENTATIONSUBCONTEXT", &format!("'{id}','{kind}',*,*,*,*,{model},$,.{view}.,$"));
        let body = sub(&mut step, "Body", "Model", "MODEL_VIEW")?;
        let axis = sub(&mut step, "Axis", "Model", "MODEL_VIEW")?;
        let footprint = sub(&mut step, "FootPrint", "Model", "PLAN_VIEW")?;
        let annotation = sub(&mut step, "Annotation", "Plan", "PLAN_VIEW")?;
        let reference = sub(&mut step, "Reference", "Model", "MODEL_VIEW")?;
        let plan = if plan {
            let root = step.add("IFCGEOMETRICREPRESENTATIONCONTEXT", &format!("$,'Plan',2,1.E-05,{identity2},$"))?;
            let sub = |step: &mut Step<W>, id: &str| step.add("IFCGEOMETRICREPRESENTATIONSUBCONTEXT", &format!("'{id}','Plan',*,*,*,*,{root},$,.PLAN_VIEW.,$"));
            Some((root, Plan2D { footprint: sub(&mut step, "FootPrint")?, axis: sub(&mut step, "Axis")?, reference: sub(&mut step, "Reference")? }))
        } else {
            None
        };
        let metre = step.add("IFCSIUNIT", "*,.LENGTHUNIT.,$,.METRE.")?;
        let area = step.add("IFCSIUNIT", "*,.AREAUNIT.,$,.SQUARE_METRE.")?;
        let volume = step.add("IFCSIUNIT", "*,.VOLUMEUNIT.,$,.CUBIC_METRE.")?;
        let angle = step.add("IFCSIUNIT", "*,.PLANEANGLEUNIT.,$,.RADIAN.")?;
        let units = step.add("IFCUNITASSIGNMENT", &refs(&[metre, area, volume, angle]))?;
        let ids = Identities::read(src.doc, src.drawing.filter(|d| !d.is_nil()).unwrap_or_else(|| identity::file_drawing(&src.name)));
        let drawing = ids.drawing();
        let mut guids = HashSet::new();
        let mut g = |role: &str| unique(&mut guids, identity::derive(drawing, role));
        let project_name = src.site.map(|s| s.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| src.name.clone());
        let project = step.add(
            "IFCPROJECT",
            &format!(
                "{},$,{},{},$,$,$,{},{units}",
                text(&g("project")),
                text(&project_name),
                text(&format!("Open Infra Studio — {}", src.name)),
                refs(&[model].into_iter().chain(plan.map(|(root, _)| root)).collect::<Vec<Id>>())
            ),
        )?;
        let site_placement = step.add("IFCLOCALPLACEMENT", &format!("$,{world}"))?;
        let placement = step.add("IFCLOCALPLACEMENT", &format!("{site_placement},{world}"))?;
        let (lat, lon) = match location {
            Some(s) => (compound(s.lat), compound(s.lon)),
            None => ("$".into(), "$".into()),
        };
        let site = step.add(
            "IFCSITE",
            &format!("{},$,{},$,$,{site_placement},$,$,.ELEMENT.,{lat},{lon},$,$,$", text(&g("site")), text(&project_name)),
        )?;
        step.add("IFCRELAGGREGATES", &format!("{},$,$,$,{project},({site})", text(&g("rel:project-site"))))?;
        let c = Common { world, z_axis, identity2, line2, model, body, axis, footprint, annotation, reference, placement, metre, plan: plan.map(|(_, p)| p) };
        let mut x = Exporter {
            src,
            location,
            step,
            fr,
            base,
            ids,
            guids,
            exported: Vec::new(),
            c,
            surface_styles: HashMap::new(),
            curve_styles: HashMap::new(),
            layer_colours: HashMap::new(),
            layer_items: BTreeMap::new(),
            standing: BTreeMap::new(),
            project,
            site,
        };
        x.layer_colours = layer_colours(src.doc);
        Ok(x)
    }

    fn gid(&mut self, object: Uuid) -> String {
        text(&unique(&mut self.guids, object))
    }

    fn guid(&mut self, owner: Uuid, role: &str) -> String {
        self.gid(identity::derive(owner, role))
    }

    fn drawing_guid(&mut self, role: &str) -> String {
        self.guid(self.ids.drawing(), role)
    }

    fn georeference(&mut self, report: &mut Report, heights: &HeightReferences) -> io::Result<()> {
        let vertical = match heights.common() {
            Ok(reference) => opt_text(Some(&reference.datum)),
            Err(why) => {
                report.height_warning = Some(format!("{} ({why})", crate::lang::tr("Hoogtereferentie weggelaten", "Height reference omitted")));
                "$".into()
            }
        };
        let Some(site) = self.location else { return Ok(()) };
        let unit = site.crs_unit_in_metres();
        let (map_unit, scale) = if (unit - 1.0).abs() < 1e-12 {
            (self.c.metre.clone(), "$".to_owned())
        } else {
            let name = if (unit - 1200.0 / 3937.0).abs() < 1e-12 { "US SURVEY FOOT" } else if (unit - 0.3048).abs() < 1e-12 { "FOOT" } else { "MAP UNIT" };
            let dimensions = self.step.add("IFCDIMENSIONALEXPONENTS", "1,0,0,0,0,0,0")?;
            let measure = self.step.add("IFCMEASUREWITHUNIT", &format!("IFCLENGTHMEASURE({}),{}", real(unit), self.c.metre))?;
            (self.step.add("IFCCONVERSIONBASEDUNIT", &format!("{dimensions},.LENGTHUNIT.,{},{measure}", text(name)))?, real(1.0 / site.drawing_metres_per_unit()))
        };
        let crs = self.step.add(
            "IFCPROJECTEDCRS",
            &format!("{},{},$,{vertical},$,$,{map_unit}", text(&site.crs), opt_text(Some(&site.crs_name))),
        )?;
        self.step.add(
            "IFCMAPCONVERSION",
            &format!("{},{crs},{},{},0.,1.,0.,{scale}", self.c.model, real(self.base[0]), real(self.base[1])),
        )?;
        report.crs = Some(site.crs.clone());
        Ok(())
    }

    fn colour(&self, e: &EntityType) -> (u8, u8, u8) {
        match e.common().color {
            Color::Rgb { r, g, b } => (r, g, b),
            c @ Color::Index(_) => c.rgb().unwrap_or((128, 128, 128)),
            _ => self.layer_colours.get(&e.common().layer).copied().unwrap_or((160, 160, 160)),
        }
    }

    fn surface_style(&mut self, rgb: (u8, u8, u8), transparency: u8) -> io::Result<Id> {
        if let Some(id) = self.surface_styles.get(&(rgb.0, rgb.1, rgb.2, transparency)) {
            return Ok(*id);
        }
        let colour = self.step.add("IFCCOLOURRGB", &format!("$,{}", rgb_args(rgb)))?;
        let t = if transparency == 0 { "$".to_string() } else { real((transparency as f64 / 255.0 * 1000.0).round() / 1000.0) };
        let shading = self.step.add("IFCSURFACESTYLESHADING", &format!("{colour},{t}"))?;
        let style = self.step.add("IFCSURFACESTYLE", &format!("$,.BOTH.,({shading})"))?;
        self.surface_styles.insert((rgb.0, rgb.1, rgb.2, transparency), style);
        Ok(style)
    }

    fn curve_style(&mut self, rgb: (u8, u8, u8)) -> io::Result<Id> {
        if let Some(id) = self.curve_styles.get(&rgb) {
            return Ok(*id);
        }
        let colour = self.step.add("IFCCOLOURRGB", &format!("$,{}", rgb_args(rgb)))?;
        let style = self.step.add("IFCCURVESTYLE", &format!("$,$,$,{colour},.T."))?;
        self.curve_styles.insert(rgb, style);
        Ok(style)
    }

    fn style(&mut self, item: Id, style: Id) -> io::Result<()> {
        self.step.add("IFCSTYLEDITEM", &format!("{item},({style}),$")).map(|_| ())
    }

    fn face_set(&mut self, verts: &[[f64; 3]], tris: &[[usize; 3]]) -> io::Result<Id> {
        let pts = self.step.add("IFCCARTESIANPOINTLIST3D", &format!("{},$", coord_list(verts)))?;
        self.step.add("IFCTRIANGULATEDFACESET", &format!("{pts},$,$,{},$", index_list(tris)))
    }

    fn poly_curve(&mut self, pts: &[[f64; 3]], mids: &[Option<[f64; 3]>], closed: bool, d3: bool) -> io::Result<Id> {
        let mut all: Vec<[f64; 3]> = pts.to_vec();
        let mut segments: Vec<String> = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        let flush = |run: &mut Vec<usize>, segments: &mut Vec<String>| {
            if run.len() >= 2 {
                segments.push(format!("IFCLINEINDEX(({}))", run.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(",")));
            }
            run.clear();
        };
        for (i, m) in mids.iter().enumerate() {
            let (a, b) = (i, if i + 1 < pts.len() { i + 1 } else { 0 });
            match m {
                None => {
                    if run.last() != Some(&a) {
                        flush(&mut run, &mut segments);
                        run.push(a);
                    }
                    run.push(b);
                }
                Some(mid) => {
                    flush(&mut run, &mut segments);
                    all.push(*mid);
                    segments.push(format!("IFCARCINDEX(({},{},{}))", a + 1, all.len(), b + 1));
                }
            }
        }
        flush(&mut run, &mut segments);
        let list = if d3 {
            self.step.add("IFCCARTESIANPOINTLIST3D", &format!("{},$", coord_list(&all)))?
        } else {
            let flat: Vec<[f64; 2]> = all.iter().map(|p| [p[0], p[1]]).collect();
            self.step.add("IFCCARTESIANPOINTLIST2D", &format!("{},$", coord_list(&flat)))?
        };
        let segs = if is_line_index(mids) && !closed { "$".to_string() } else { format!("({})", segments.join(",")) };
        self.step.add("IFCINDEXEDPOLYCURVE", &format!("{list},{segs},.F."))
    }

    fn items(&mut self, e: &EntityType, geo: &Geo, element: bool, closed_footprint: bool) -> io::Result<Vec<((&'static str, &'static str), Id)>> {
        let rgb = self.colour(e);
        let layer = e.common().layer.clone();
        let mut out = Vec::new();
        match geo {
            Geo::Mesh { verts, tris } => {
                let item = self.face_set(verts, tris)?;
                let t = match e.common().transparency {
                    ocs_plugin_api::host::codec::Transparency::Explicit(a) => a,
                    _ => 0,
                };
                let s = self.surface_style(rgb, t)?;
                self.style(item, s)?;
                out.push((("Body", "Tessellation"), item));
            }
            Geo::Curve { pts, mids, closed } => {
                let d3 = geo.is_3d();
                let item = self.poly_curve(pts, mids, *closed, d3)?;
                let s = self.curve_style(rgb)?;
                self.style(item, s)?;
                let ty = if d3 { "Curve3D" } else { "Curve2D" };
                let id = if !element { "Annotation" } else if *closed && closed_footprint { "FootPrint" } else { "Axis" };
                out.push(((id, ty), item));
            }
            Geo::Point([x, y], height) => {
                let coords = match height {
                    Some(z) => format!("({},{},{})", coord(*x), coord(*y), coord(*z)),
                    None => format!("({},{})", coord(*x), coord(*y)),
                };
                let item = self.step.add("IFCCARTESIANPOINT", &coords)?;
                out.push(((if element { "Reference" } else { "Annotation" }, "Point"), item));
            }
            Geo::Text { at, value, rotation } => {
                let pt = self.step.add("IFCCARTESIANPOINT", &format!("({},{},{})", coord(at[0]), coord(at[1]), coord(at[2])))?;
                let dir = self.step.add("IFCDIRECTION", &format!("({},{},0.)", real(rotation.cos()), real(rotation.sin())))?;
                let place = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{pt},{},{dir}", self.c.z_axis))?;
                let item = self.step.add("IFCTEXTLITERAL", &format!("{},{place},.RIGHT.", text(value)))?;
                let s = self.curve_style(rgb)?;
                self.style(item, s)?;
                out.push((("Annotation", "Annotation2D"), item));
            }
        }
        for (_, id) in &out {
            self.layer_items.entry(layer.clone()).or_default().push(*id);
        }
        Ok(out)
    }

    fn context_of(&self, identifier: &str) -> Id {
        match identifier {
            "Body" => self.c.body,
            "Axis" => self.c.axis,
            "FootPrint" => self.c.footprint,
            "Reference" => self.c.reference,
            _ => self.c.annotation,
        }
    }

    fn shape(&mut self, reps: &BTreeMap<(&'static str, &'static str), Vec<Id>>) -> io::Result<String> {
        self.shape_in(reps, None)
    }

    fn shape_in(&mut self, reps: &BTreeMap<(&'static str, &'static str), Vec<Id>>, plan: Option<Plan2D>) -> io::Result<String> {
        if reps.is_empty() {
            return Ok("$".into());
        }
        let mut ids = Vec::new();
        let mut keys: Vec<_> = reps.keys().copied().collect();
        keys.sort_by_key(|(id, _)| if *id == "Body" { 0 } else { 1 });
        for key in keys {
            let ctx = match (plan, key) {
                (Some(p), ("FootPrint", _)) => p.footprint,
                (Some(p), ("Axis", "Curve2D")) => p.axis,
                (Some(p), ("Reference", _)) => p.reference,
                _ => self.context_of(key.0),
            };
            ids.push(self.step.add("IFCSHAPEREPRESENTATION", &format!("{ctx},'{}','{}',{}", key.0, key.1, refs(&reps[&key])))?);
        }
        Ok(format!("{}", self.step.add("IFCPRODUCTDEFINITIONSHAPE", &format!("$,$,{}", refs(&ids)))?))
    }

    fn sewer_body(&mut self, e: &EntityType, geo: &Geo, data: &Data) -> io::Result<Option<Id>> {
        let num = |k: &str| get(data, k).and_then(|v| v.replace(',', ".").parse::<f64>().ok()).filter(|v| v.is_finite());
        let item = match (geo, e) {
            (Geo::Curve { pts, closed: false, .. }, _) if pts.len() >= 2 => {
                let (Some(b0), Some(b1)) = (num("bob_van").or_else(|| num("bob_beginpunt_leiding")), num("bob_eindpunt_leiding").or_else(|| num("bob_naar"))) else { return Ok(None) };
                let inner = num("binnendiameter").or_else(|| num("breedte_leiding")).or_else(|| num("diameter")).filter(|d| *d > 10.0).map(|d| d / 1000.0);
                let Some(d) = inner else { return Ok(None) };
                let t = num("wanddikte").unwrap_or(0.0).max(0.0) / 1000.0;
                let steps: Vec<f64> = pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).collect();
                let total = steps.iter().sum::<f64>().max(1e-9);
                let mut run = 0.0;
                let mut line = Vec::with_capacity(pts.len());
                for (i, p) in pts.iter().enumerate() {
                    run += if i == 0 { 0.0 } else { steps[i - 1] };
                    let bob = if i + 1 == pts.len() { b1 } else { b0 + (b1 - b0) * run / total };
                    line.push(self.step.add("IFCCARTESIANPOINT", &format!("({},{},{})", coord(p[0]), coord(p[1]), coord(bob + d / 2.0)))?);
                }
                let line = self.step.add("IFCPOLYLINE", &refs(&line))?;
                let inner_r = if t > 0.0 { real(d / 2.0) } else { "$".into() };
                self.step.add("IFCSWEPTDISKSOLID", &format!("{line},{},{inner_r},$,$", real(d / 2.0 + t)))?
            }
            (_, EntityType::Circle(_) | EntityType::Insert(_)) => {
                let top = num("maaiveld").or_else(|| num("maaiveldhoogte"));
                let bottom = num("bob_laagst").or_else(|| top.zip(num("hoogte_put")).map(|(t, h)| t - h / 1000.0));
                let (Some(top), Some(bottom)) = (top, bottom) else { return Ok(None) };
                if top <= bottom || unstated(&e.common().layer, data).size {
                    return Ok(None);
                }
                let stated = gwsw::manhole_size(num("breedte_put"), num("lengte_put"), get(data, "vorm_put")).map(|[width, _]| width / 2000.0);
                let (centre, drawn) = match e {
                    EntityType::Circle(c) => (c.center, Some(c.radius / self.fr.f)),
                    EntityType::Insert(i) => (i.insert_point, None),
                    _ => return Ok(None),
                };
                let Some(r) = stated.or(drawn) else { return Ok(None) };
                let at = self.fr.p(centre.x, centre.y, 0.0);
                let o = self.step.add("IFCCARTESIANPOINT", &format!("({},{},{})", coord(at[0]), coord(at[1]), coord(bottom)))?;
                let place = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{o},$,$"))?;
                let profile = self.step.add("IFCCIRCLEPROFILEDEF", &format!(".AREA.,$,$,{}", real(r)))?;
                self.step.add("IFCEXTRUDEDAREASOLID", &format!("{profile},{place},{},{}", self.c.z_axis, real(top - bottom)))?
            }
            _ => return Ok(None),
        };
        let rgb = self.colour(e);
        let s = self.surface_style(rgb, 0)?;
        self.style(item, s)?;
        self.layer_items.entry(e.common().layer.clone()).or_default().push(item);
        Ok(Some(item))
    }

    fn psets(&mut self, object: Uuid, prefix: &str, owner: Id, layer: &str, ln: Option<&LayerName>, data: &Data) -> io::Result<()> {
        let mut nlcs_props: Data = vec![("Laag".into(), layer.to_string())];
        if let Some(ln) = ln {
            nlcs_props.push(("Status".into(), format!("{} ({})", ln.status.code(), ln.status.nlcs_label())));
            nlcs_props.push(("Discipline".into(), ln.discipline.clone()));
            nlcs_props.push(("Hoofdgroep".into(), format!("{} ({})", ln.group, nlcs::group_name(&ln.group))));
            nlcs_props.push(("Object".into(), ln.object.clone()));
            nlcs_props.push(("Element".into(), ln.element.clone()));
        }
        self.pset(object, &format!("{prefix}nlcs"), "OpenInfra_NLCS", &nlcs_props, owner)?;
        if !data.is_empty() {
            let read: Data = without_cut_lists(data).into_iter().map(|(k, v)| (k.clone(), shown(data, &k).unwrap_or(v))).collect();
            self.pset(object, &format!("{prefix}data"), "OpenInfra_ObjectData", &read, owner)?;
        }
        Ok(())
    }

    fn pset(&mut self, object: Uuid, key: &str, name: &str, props: &Data, owner: Id) -> io::Result<()> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for (k, v) in props {
            if v.is_empty() || !seen.insert(k.clone()) {
                continue;
            }
            ids.push(self.step.add("IFCPROPERTYSINGLEVALUE", &format!("{},$,{},$", text(k), value(v)))?);
        }
        if ids.is_empty() {
            return Ok(());
        }
        let g = self.guid(object, &format!("pset:{key}"));
        let set = self.step.add("IFCPROPERTYSET", &format!("{g},$,{},$,{}", text(name), refs(&ids)))?;
        let g = self.guid(object, &format!("rel:{key}"));
        self.step.add("IFCRELDEFINESBYPROPERTIES", &format!("{g},$,$,$,({owner}),{set}")).map(|_| ())
    }

    fn element(&mut self, g: &str, class: &Class, name: &str, description: &str, tag: Option<&str>, shape: &str) -> io::Result<Id> {
        let (has_tag, has_type) = tail(class.ifc);
        let mut args = format!(
            "{g},$,{},{},{},{},{shape}",
            text(name),
            opt_text(Some(description)),
            opt_text(class.object_type.as_deref()),
            self.c.placement
        );
        if has_tag {
            args.push_str(&format!(",{}", opt_text(tag)));
        }
        if has_type {
            args.push_str(&format!(",{}", class.predefined.map(|p| format!(".{p}.")).unwrap_or_else(|| "$".into())));
        }
        self.step.add(&class.ifc.to_ascii_uppercase(), &args)
    }

    fn run(&mut self, opt: &Options, report: &mut Report) -> io::Result<()> {
        let mut heights = HeightReferences::default();
        let doc = self.src.doc;
        let terrains = crate::civiel::terrein::TerrainGroups::with(doc, &self.ids);
        let fr = self.fr;
        let frames: Vec<[f64; 4]> = doc
            .model_space_entities()
            .filter(|e| matches!(e, EntityType::LwPolyline(l) if l.is_closed || is_ring(l)))
            .filter(|e| nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" && ln.object == "PROFIELBALK"))
            .filter_map(|e| geometry(e, &fr).ok().map(|g| g.bbox()))
            .collect();
        let project = self.src.site.map(|s| {
            let r = s.drawing_rect(fr.f);
            let (a, b) = (fr.p(r[0], r[1], 0.0), fr.p(r[2], r[3], 0.0));
            [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
        });
        let inside = |b: &[f64; 4], mesh: bool| {
            let within = frames.iter().any(|r| b[0] >= r[0] - 1e-6 && b[1] >= r[1] - 1e-6 && b[2] <= r[2] + 1e-6 && b[3] <= r[3] + 1e-6);
            let beside = |a: &[f64; 4]| b[2] < a[0] || b[0] > a[2] || b[3] < a[1] || b[1] > a[3];
            let near = || {
                let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
                frames.iter().any(|r| {
                    let (mx, my) = ((r[2] - r[0]) * 0.25, (r[3] - r[1]) * 0.25);
                    c[0] >= r[0] - mx && c[0] <= r[2] + mx && c[1] >= r[1] - my && c[1] <= r[3] + my
                })
            };
            within || (!mesh && project.as_ref().is_some_and(beside) && near())
        };

        let mut groups: Vec<Group> = Vec::new();
        let mut by_key: HashMap<String, usize> = HashMap::new();
        let mut axes: Vec<(&EntityType, Data)> = Vec::new();
        let things_on = opt.things;
        let mut skip = |r: &str| *report.skipped.entry(r.to_string()).or_insert(0) += 1;
        let library_part = host::output_parts(doc, fr.f);
        let road_lines = crate::hoeveelheden::RoadLines::of(doc, fr.f, &|_| true);
        for e in doc.model_space_entities() {
            let h = e.common().handle;
            if opt.only.as_ref().is_some_and(|s| !s.contains(&h)) || crate::compare::is_overlay(e) || (things_on && things_ifc::is_thing(e)) {
                continue;
            }
            if opt.only.is_none() && crate::civiel::levering::superseded_by(e).is_some() {
                report.superseded.insert(crate::object_data::value(e, "terrein").unwrap_or_default().to_owned());
                continue;
            }
            let geo = match geometry(e, &fr) {
                Ok(g) => g,
                Err(r) => {
                    skip(r);
                    continue;
                }
            };
            if opt.no_texts && matches!(geo, Geo::Text { .. }) {
                skip("tekst");
                continue;
            }
            let layer = e.common().layer.clone();
            let mut fields = crate::object_data::data(e);
            crate::civiel::riool::round_as_drawn_now(&mut fields);
            let (ln, item) = match library_part(e, &fields) {
                Some(part) => match part.primary {
                    Some(p) => (Some(p.role), Some(p.item)),
                    None => (None, None),
                },
                None => (nlcs::parse_layer(&layer).ok(), None),
            };
            if crate::profielkader::is_profile_data(&fields) {
                skip("profiel- en dwarsprofielweergave");
                continue;
            }
            let data = attributes(fields);
            if get(&data, "bladen").is_some() {
                skip("tekenblad en profielkader");
                continue;
            }
            if opt.no_texts && kind_of_label(|key| get(&data, key)).is_some() {
                skip("tekst");
                continue;
            }
            if get(&data, "profieltype").is_some() {
                skip("profieltype");
                continue;
            }
            let mut cl = match classify(ln.as_ref(), &layer, &data, &geo) {
                Ok(c) => match item {
                    Some(item) => library_class(c, item),
                    None => c,
                },
                Err(r) => {
                    skip(r);
                    continue;
                }
            };
            if !frames.is_empty() && !(ln.as_ref().is_some_and(|l| l.group == "AL")) && inside(&geo.bbox(), matches!(geo, Geo::Mesh { .. })) {
                skip("profiel- en dwarsprofielweergave");
                continue;
            }
            let geo = match (&geo, ln.as_ref().map(|l| l.element.as_str()), e) {
                (Geo::Curve { .. }, Some("S"), EntityType::Circle(c)) => Geo::point(fr.p(c.center.x, c.center.y, c.center.z)),
                _ => geo,
            };
            if cl.role == Role::Axis {
                if Alignment::from_entity(e).is_some() {
                    axes.push((e, data));
                    self.exported.push(h);
                    continue;
                }
                cl = annotation("USERDEFINED", cl.object_type.clone());
            }
            let elevations = match &geo {
                Geo::Mesh { .. } => geo.is_3d() || HeightReference::from_object(e).known(),
                Geo::Curve { .. } => get(&data, "corridor").is_some()
                    || (geo.is_3d() && !crate::civiel::landmeten::is_cross(e)),
                Geo::Point(_, Some(z)) => matches!(e, EntityType::Point(_)) || *z != 0.0,
                Geo::Point(_, None) | Geo::Text { .. } => false,
            };
            let sewer = matches!(cl.ifc, "IfcPipeSegment" | "IfcDistributionChamberElement");
            if elevations && !sewer {
                if road_lines.designed(e) {
                    heights.add(HeightReference::as_ground());
                } else {
                    heights.include(e);
                }
            }
            let id = get(&data, "identificatie").or_else(|| get(&data, "lokaal_id")).map(str::to_string);
            let bro = get(&data, "bro_id").map(str::to_string);
            let key = match cl.role {
                Role::Terrain if cl.predefined == Some("TERRAIN") && road_of(&data).is_none() => {
                    format!("terrain:{layer}:{}", terrains.counted(e))
                }
                Role::Terrain => format!("terrain:{layer}:{}:{}", get(&data, "bron").unwrap_or(""), road_of(&data).unwrap_or_default()),
                Role::Building => format!("building:{}", id.clone().unwrap_or_else(|| format!("{h:?}"))),
                _ if cl.ifc != "IfcAnnotation" && get(&data, "mesh").is_some() => format!("mesh:{layer}:{}", get(&data, "mesh").unwrap_or("")),
                _ if cl.ifc != "IfcAnnotation" && id.is_some() => format!("{}:{}", cl.ifc, id.clone().unwrap_or_default()),
                _ => format!("entity:{}", handle_text(h)),
            };
            let own = self.ids.get(h);
            let (key, object) = if key.starts_with("entity:") {
                (key, own.element())
            } else {
                let object = match own.state {
                    identity::State::Derived => {
                        let object = identity::derive(self.ids.drawing(), &format!("group:{key}"));
                        self.ids.adopt(h, object);
                        object
                    }
                    _ => own.object,
                };
                (format!("{key}\u{1f}{object}"), object)
            };
            let gi = match by_key.get(&key) {
                Some(i) => *i,
                None => {
                    let name = match (cl.role, get(&data, "terrein")) {
                        (Role::Terrain, Some(name)) => name.to_string(),
                        (Role::Building, _) => format!("{} {}", crate::lang::tr("Pand", "Building"), id.clone().unwrap_or_default()).trim().to_string(),
                        (Role::Stratum, _) => get(&data, "grondsoort").or_else(|| get(&data, "grondsoort_nen")).map(str::to_string).unwrap_or_else(|| cl.object_type.clone().unwrap_or_default()),
                        _ => ["naam", "name", "put", "leiding"]
                            .iter()
                            .find_map(|key| shown(&data, key))
                            .or_else(|| match &geo {
                                Geo::Text { value, .. } => Some(value.clone()),
                                _ => None,
                            })
                            .unwrap_or_else(|| cl.object_type.clone().unwrap_or_else(|| layer.clone())),
                    };
                    let road = road_of(&data);
                    groups.push(Group {
                        object,
                        class: cl.clone(),
                        name: name.chars().take(LONGEST_LABEL).collect(),
                        handles: Vec::new(),
                        layer: layer.clone(),
                        ln: ln.clone(),
                        data: data.clone(),
                        reps: BTreeMap::new(),
                        merged: (cl.role == Role::Terrain).then(Merged::default),
                        parent: (cl.role == Role::Stratum).then(|| bro.clone().unwrap_or_else(|| handle_text(h))),
                        road,
                        bbox: [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
                    });
                    by_key.insert(key, groups.len() - 1);
                    groups.len() - 1
                }
            };
            groups[gi].handles.push(h);
            self.exported.push(h);
            let b = geo.bbox();
            let gb = &mut groups[gi].bbox;
            *gb = [gb[0].min(b[0]), gb[1].min(b[1]), gb[2].max(b[2]), gb[3].max(b[3])];
            if let (Some(m), Geo::Mesh { verts, tris }) = (groups[gi].merged.as_mut(), &geo) {
                let rgb = self.colour(e);
                m.add(verts, tris, rgb);
                continue;
            }
            let element = groups[gi].class.ifc != "IfcAnnotation";
            for (k, item) in self.items(e, &geo, element, true)? {
                groups[gi].reps.entry(k).or_default().push(item);
            }
            if sewer {
                let clipped = get(&data, crate::riolering::CUT);
                report.clipped_sewers.extend(clipped.map(str::to_string));
                let body = if clipped.is_some() { None } else { self.sewer_body(e, &geo, &data)? };
                let gwsw = ln.as_ref().is_some_and(|l| l.group == "RI")
                    && get(&data, "riool").is_none()
                    && ["bob_beginpunt_leiding", "bob_eindpunt_leiding", "maaiveldhoogte"].iter().any(|k| get(&data, k).is_some());
                if elevations || body.is_some() || gwsw || !sewer_props(&layer, &data).is_empty() {
                    let reference = HeightReference::from_object(e);
                    heights.add(if !reference.known() && gwsw { HeightReference::nap() } else { reference });
                }
                if let Some(item) = body {
                    groups[gi].reps.entry(("Body", "SweptSolid")).or_default().push(item);
                }
            }
        }

        let mut alignments = Vec::new();
        let mut alignment_ids: HashMap<String, Id> = HashMap::new();
        for (e, data) in &axes {
            let Some(al) = Alignment::from_entity(e) else { continue };
            let design = if al.name.is_empty() { Ok(None) } else { crate::civiel::corridor::profile_of(doc, e.common().handle, &al.name) };
            let pvis = design.unwrap_or_else(|why| {
                report.left_out.push(crate::panel::view::capital(&why));
                None
            });
            report.left_out.extend(crate::civiel::spoor::why_its_cant_is_left_out(e));
            if let Some(id) = self.alignment(e, &al, data, pvis.as_deref())? {
                if let Some(line) = crate::civiel::as_profiel::design_line(doc, e.common().handle, &al.name).filter(|_| pvis.is_some()) {
                    heights.add(crate::civiel::as_profiel::heights_of_design(line));
                }
                alignments.push(id);
                alignment_ids.insert(al.name.clone(), id);
                alignment_ids.insert(handle_text(e.common().handle), id);
            }
        }
        report.alignments = alignments.len();
        let things = if things_on { self.prepare_things(opt, report, &mut heights)? } else { Vec::new() };
        self.georeference(report, &heights)?;

        let ground_groups: Vec<_> = groups.iter().enumerate().filter(|(_, g)| {
            g.class.role == Role::Terrain && g.class.predefined == Some("TERRAIN") && g.road.is_none()
                && g.ln.as_ref().is_some_and(|l| l.status == nlcs::Status::B && l.object == "TRIANGULATIE")
                && g.merged.as_ref().is_some_and(|m| !m.tris.is_empty())
        }).map(|(i, _)| i).collect();
        let ground_index = match ground_groups.as_slice() { [i] => Some(*i), _ => None };
        if ground_index.is_none() {
            for g in groups.iter_mut().filter(|g| g.class.ifc == "IfcEarthworksCut") {
                g.class = class("IfcGeographicElement", Some("USERDEFINED"), g.class.object_type.clone());
            }
        }
        let mut cuts: Vec<(usize, Id, Uuid)> = Vec::new();
        let pavements: Vec<(usize, [f64; 4])> = groups.iter().enumerate().filter(|(_, g)| g.class.ifc == "IfcPavement").map(|(i, g)| (i, g.bbox)).collect();
        let hosts: Vec<Option<usize>> = groups
            .iter()
            .map(|g| {
                if g.class.ifc != "IfcSurfaceFeature" {
                    return None;
                }
                let c = [(g.bbox[0] + g.bbox[2]) / 2.0, (g.bbox[1] + g.bbox[3]) / 2.0];
                pavements
                    .iter()
                    .filter(|(_, b)| c[0] >= b[0] && c[0] <= b[2] && c[1] >= b[1] && c[1] <= b[3])
                    .min_by(|a, b| area(&a.1).total_cmp(&area(&b.1)))
                    .map(|(i, _)| *i)
            })
            .collect();
        for (g, host) in groups.iter_mut().zip(&hosts) {
            if g.class.ifc == "IfcSurfaceFeature" && host.is_none() {
                g.class = class("IfcCivilElement", None, g.class.object_type.clone());
            }
        }
        let mut written: Vec<Option<Id>> = vec![None; groups.len()];
        let mut features: Vec<(usize, Id)> = Vec::new();

        let mut contained: Vec<Id> = Vec::new();
        let mut buildings: Vec<Id> = Vec::new();
        let mut strata: BTreeMap<String, (Vec<Id>, String, Uuid)> = BTreeMap::new();
        let mut roads: BTreeMap<String, Vec<Id>> = BTreeMap::new();
        let mut joins: Vec<(usize, String)> = Vec::new();
        let road_surfaces: Vec<(&String, &Merged)> = groups.iter().filter(|s| s.class.role == Role::Terrain).filter_map(|s| s.road.as_ref().zip(s.merged.as_ref())).collect();
        for (gi, g) in groups.iter().enumerate() {
            if g.road.is_some() || g.handles.len() != 1 {
                continue;
            }
            let Some(EntityType::Polyline3D(p)) = doc.get_entity(g.handles[0]) else { continue };
            let Some(v) = p.vertices.first() else { continue };
            let q = fr.p(v.position.x, v.position.y, v.position.z);
            let key = ((q[0] * 1000.0).round() as i64, (q[1] * 1000.0).round() as i64, (q[2] * 1000.0).round() as i64);
            if let Some((road, _)) = road_surfaces.iter().find(|(_, m)| m.index.contains_key(&key)) {
                joins.push((gi, (*road).clone()));
            }
        }
        for (gi, r) in joins {
            groups[gi].road = Some(r);
        }
        let mut grounds = Vec::new();
        for index in ground_groups {
            let g = &groups[index];
            if !groups.iter().any(|r| r.road.is_some() && r.merged.is_some() && boxes_overlap(r.bbox, g.bbox)) {
                continue;
            }
            if let Some(tin) = Tin::read(g.handles.iter().filter_map(|&h| doc.get_entity(h))).map_err(io::Error::other)? {
                grounds.push(Ground { index, object: g.object, bbox: g.bbox, tin });
            }
        }
        let objects: Vec<Uuid> = groups.iter().map(|g| g.object).collect();
        let mut road_parts: BTreeMap<String, RoadParts> = BTreeMap::new();
        for (gi, gr) in groups.iter_mut().enumerate() {
            if let (Role::Terrain, Some(road), Some(m)) = (gr.class.role, gr.road.clone(), gr.merged.as_ref()) {
                if let Some(mut rp) = self.corridor_parts(gr, m, objects[gi], &grounds, report)? {
                    cuts.append(&mut rp.cuts);
                    road_parts.entry(road).or_default().join(rp);
                    continue;
                }
            }
            if let Some(m) = gr.merged.take() {
                if m.tris.is_empty() {
                    continue;
                }
                let item = self.face_set(&m.verts, &m.tris)?;
                if m.colours.len() == 1 {
                    let s = self.surface_style(m.colours[0], 0)?;
                    self.style(item, s)?;
                } else {
                    let list: Vec<String> = m.colours.iter().map(|c| format!("({})", rgb_args(*c))).collect();
                    let colours = self.step.add("IFCCOLOURRGBLIST", &format!("({})", list.join(",")))?;
                    let index: Vec<String> = m.face_colour.iter().map(|c| (c + 1).to_string()).collect();
                    self.step.add("IFCINDEXEDCOLOURMAP", &format!("{item},$,{colours},({})", index.join(",")))?;
                    let s = self.surface_style(m.colours[0], 0)?;
                    self.style(item, s)?;
                }
                self.layer_items.entry(gr.layer.clone()).or_default().push(item);
                gr.reps.entry(("Body", "Tessellation")).or_default().push(item);
            }
            let shape = self.shape(&gr.reps)?;
            let object = objects[gi];
            let tag = gr.handles.first().map(|h| handle_text(*h));
            let description = format!("DWG {}", gr.handles.iter().take(8).map(|h| handle_text(*h)).collect::<Vec<_>>().join(" "));
            let id = match gr.class.role {
                Role::Building => {
                    let g = self.gid(object);
                    let terrain = get(&gr.data, "maaiveld_m").and_then(|v| v.parse::<f64>().ok()).map(real).unwrap_or_else(|| "$".into());
                    let id = self.step.add(
                        "IFCBUILDING",
                        &format!("{g},$,{},{},{},{},{shape},$,.ELEMENT.,$,{terrain},$", text(&gr.name), text(&description), opt_text(gr.class.object_type.as_deref()), self.c.placement),
                    )?;
                    buildings.push(id);
                    id
                }
                _ => {
                    let g = self.gid(object);
                    let id = self.element(&g, &gr.class, &gr.name, &description, tag.as_deref(), &shape)?;
                    written[gi] = Some(id);
                    match (&gr.class.role, &gr.parent, &gr.road) {
                        _ if gr.class.ifc == "IfcEarthworksCut" => cuts.extend(ground_index.map(|i| (i, id, object))),
                        _ if gr.class.ifc == "IfcSurfaceFeature" => features.push((hosts[gi].unwrap_or(0), id)),
                        (Role::Stratum, Some(p), _) => {
                            let hole = get(&gr.data, "bro_id").map(|bro| identity::derive(self.ids.drawing(), &format!("borehole:{bro}"))).unwrap_or(object);
                            strata.entry(p.clone()).or_insert_with(|| (Vec::new(), gr.class.object_type.clone().unwrap_or_default(), hole)).0.push(id)
                        }
                        (_, _, Some(r)) => roads.entry(r.clone()).or_default().push(id),
                        _ => contained.push(id),
                    }
                    id
                }
            };
            *report.classes.entry(if gr.class.role == Role::Building { "IfcBuilding".into() } else { gr.class.ifc.to_string() }).or_insert(0) += 1;
            let (layer, ln, data) = (gr.layer.clone(), gr.ln.clone(), std::mem::take(&mut gr.data));
            self.psets(object, "", id, &layer, ln.as_ref(), &data)?;
            let sewer = sewer_props(&layer, &data);
            if !sewer.is_empty() {
                self.pset(object, "riool", "OpenInfra_Sewer", &sewer, id)?;
            }
        }
        for el in &things {
            let (id, facility) = self.thing(el, report)?;
            if facility {
                buildings.push(id);
            } else {
                contained.push(id);
            }
        }
        self.standing_types()?;
        for (host, cut, object) in cuts {
            let ground = written[host].ok_or_else(|| io::Error::other("IFC cut without an exported ground"))?;
            let g = self.guid(object, "rel:voids");
            self.step.add("IFCRELVOIDSELEMENT", &format!("{g},$,$,$,{ground},{cut}"))?;
        }
        let mut by_host: BTreeMap<usize, Vec<Id>> = BTreeMap::new();
        for (host, id) in features {
            by_host.entry(host).or_default().push(id);
        }
        for (host, members) in by_host {
            if let Some(pavement) = written[host] {
                let g = self.guid(objects[host], "rel:adheres");
                self.step.add("IFCRELADHERESTOELEMENT", &format!("{g},$,$,$,{pavement},{}", refs(&members)))?;
            }
        }
        for (bro, (members, kind, object)) in &strata {
            let g = self.guid(*object, "borehole");
            let name = format!("{} {bro}", if kind.to_ascii_lowercase().contains("sondering") { "Sondering" } else { "Boring" });
            let hole = self.step.add("IFCBOREHOLE", &format!("{g},$,{},$,{},{},$,{}", text(&name), opt_text(Some(kind)), self.c.placement, text(bro)))?;
            let g = self.guid(*object, "rel:borehole");
            self.step.add("IFCRELAGGREGATES", &format!("{g},$,$,$,{hole},{}", refs(members)))?;
            contained.push(hole);
            *report.classes.entry("IfcBorehole".into()).or_insert(0) += 1;
        }
        let mut facilities = buildings.clone();
        let mut names: Vec<&String> = roads.keys().chain(road_parts.keys()).collect();
        names.sort();
        names.dedup();
        for name in names {
            let lead = identity::derive(self.ids.drawing(), &format!("road:{name}"));
            let g = self.guid(lead, "road");
            let road = self.step.add("IFCROAD", &format!("{g},$,{},$,$,{},$,$,.ELEMENT.,$", text(&road_name(name)), self.c.placement))?;
            let mut members = roads.get(name).cloned().unwrap_or_default();
            if let Some(rp) = road_parts.get(name) {
                members.extend(&rp.members);
                self.road_parts(lead, road, rp, &alignment_ids, report)?;
            }
            if !members.is_empty() {
                let g = self.guid(lead, "rel:road");
                self.contain(&g, &members, road)?;
            }
            facilities.push(road);
            *report.classes.entry("IfcRoad".into()).or_insert(0) += 1;
        }
        if !facilities.is_empty() {
            let g = self.drawing_guid("rel:site-facilities");
            self.step.add("IFCRELAGGREGATES", &format!("{g},$,$,$,{},{}", self.site, refs(&facilities)))?;
        }
        if !contained.is_empty() {
            let site = self.site;
            for (i, chunk) in contained.chunks(20_000).enumerate() {
                let g = self.drawing_guid(&format!("rel:site-contains:{i}"));
                self.contain(&g, chunk, site)?;
            }
        }
        if !alignments.is_empty() {
            let g = self.drawing_guid("rel:project-alignments");
            self.step.add("IFCRELAGGREGATES", &format!("{g},$,$,$,{},{}", self.project, refs(&alignments)))?;
            let g = self.drawing_guid("rel:site-alignments");
            self.step.add("IFCRELREFERENCEDINSPATIALSTRUCTURE", &format!("{g},$,$,$,{},{}", refs(&alignments), self.site))?;
        }
        let layers = std::mem::take(&mut self.layer_items);
        for (name, items) in layers {
            self.step.add("IFCPRESENTATIONLAYERASSIGNMENT", &format!("{},$,{},$", text(&name), refs(&items)))?;
        }
        if report.alignments > 0 {
            *report.classes.entry("IfcAlignment".into()).or_insert(0) += report.alignments;
        }
        report.identities = self
            .ids
            .stamps(self.exported.iter().copied())
            .into_iter()
            .map(|(h, record)| (h, doc.get_entity(h).map(|e| e.common().layer.clone()).unwrap_or_default(), record))
            .collect();
        Ok(())
    }

    fn prepare_things(&mut self, opt: &Options, report: &mut Report, heights: &mut HeightReferences) -> io::Result<Vec<things_ifc::Element>> {
        let doc = self.src.doc;
        let (found, unread) = things_ifc::gather(doc.model_space_entities().filter(|e| opt.only.as_ref().is_none_or(|s| s.contains(&e.common().handle))), &crate::things::body::Models::among(doc.model_space_entities()), &self.ids);
        if unread > 0 {
            *report.things_skipped.entry(crate::lang::tr("onleesbaar record", "unreadable record").into()).or_insert(0) += unread;
        }
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let store = crate::things::store::of(doc);
        let kinds = things_ifc::kinds_in(store).map_err(io::Error::other)?;
        let deliveries = things_ifc::deliveries_in(store, &kinds).map_err(io::Error::other)?;
        let ground = crate::things::ground::Ground::read(doc, self.src.f).map_err(io::Error::other)?;
        let datum = things_ifc::datum(&found, &kinds, self.src.site.and_then(crate::things::place::project_datum), ground.as_ref());
        let mut converted = datum.map(|to| Converted::new(to, datums::place(self.src.site.cloned(), self.src.f)));
        let middle = found.iter().find_map(things_ifc::spot);
        let raised = middle.zip(ground.as_ref()).and_then(|(at, g)| converted.as_mut()?.ground(g, at));
        let ground = raised.or(ground);
        let fr = self.fr;
        let to_map = |x: f64, y: f64| {
            let p = fr.p(x, y, 0.0);
            [p[0], p[1]]
        };
        let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
        let mut sayings = crate::things::originals::Sayings::new(store);
        let said: std::collections::BTreeMap<_, _> = found.iter().map(|t| (t.id, sayings.of(&t.record))).filter(|(_, s)| !s.is_empty()).collect();
        let cx = things_ifc::Context { kinds: &kinds, to_map: &to_map, datum, language, unit_factor: self.src.f, deliveries: &deliveries, ground: ground.as_ref(), said: &said };
        let mut out = Vec::with_capacity(found.len());
        for t in &found {
            let own = kinds.get(&t.record.kind).zip(things_ifc::spot(t)).and_then(|(kind, at)| converted.as_mut()?.record(&t.record, kind, at));
            match things_ifc::element(t, own.as_ref(), &cx) {
                Ok(el) => out.push(el),
                Err(why) => *report.things_skipped.entry(why.says()).or_insert(0) += 1,
            }
        }
        report.datums = converted.map(|c| c.says(&crate::lang::tr)).unwrap_or_default();
        if let Some(d) = datum.filter(|_| out.iter().any(|el| el.in_datum)) {
            heights.add(match d {
                Datum::NAP => HeightReference::nap(),
                Datum::Known(_) => HeightReference::new(&d.name(), &d.to_string()).map_err(io::Error::other)?,
                Datum::Named(name) => HeightReference::declared(name).map_err(io::Error::other)?,
            });
        }
        Ok(out)
    }

    fn solid(&mut self, s: &Solid) -> io::Result<(&'static str, Id)> {
        fn point<W: Write>(step: &mut Step<W>, p: [f64; 3]) -> io::Result<Id> {
            step.add("IFCCARTESIANPOINT", &format!("({},{},{})", coord(p[0]), coord(p[1]), coord(p[2])))
        }
        fn ring<W: Write>(step: &mut Step<W>, pts: &[[f64; 2]]) -> io::Result<Id> {
            let list = step.add("IFCCARTESIANPOINTLIST2D", &format!("{},$", coord_list(pts)))?;
            let index: Vec<String> = (1..=pts.len()).chain([1]).map(|i| i.to_string()).collect();
            step.add("IFCINDEXEDPOLYCURVE", &format!("{list},(IFCLINEINDEX(({}))),.F.", index.join(",")))
        }
        Ok(match s {
            Solid::Extrusion { outer, holes, bottom, depth } => {
                let outer = ring(&mut self.step, outer)?;
                let profile = if holes.is_empty() {
                    self.step.add("IFCARBITRARYCLOSEDPROFILEDEF", &format!(".AREA.,$,{outer}"))?
                } else {
                    let inner = holes.iter().map(|h| ring(&mut self.step, h)).collect::<io::Result<Vec<Id>>>()?;
                    self.step.add("IFCARBITRARYPROFILEDEFWITHVOIDS", &format!(".AREA.,$,{outer},{}", refs(&inner)))?
                };
                let o = point(&mut self.step, [0.0, 0.0, *bottom])?;
                let place = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{o},$,$"))?;
                ("SweptSolid", self.step.add("IFCEXTRUDEDAREASOLID", &format!("{profile},{place},{},{}", self.c.z_axis, real(*depth)))?)
            }
            Solid::Disk { path, radius } => {
                let pts = path.iter().map(|p| point(&mut self.step, *p)).collect::<io::Result<Vec<Id>>>()?;
                let line = self.step.add("IFCPOLYLINE", &refs(&pts))?;
                ("AdvancedSweptSolid", self.step.add("IFCSWEPTDISKSOLID", &format!("{line},{},$,$,$", real(*radius)))?)
            }
            Solid::Cylinder { at, height, radius } => {
                let o = point(&mut self.step, *at)?;
                let place = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{o},$,$"))?;
                let profile = self.step.add("IFCCIRCLEPROFILEDEF", &format!(".AREA.,$,$,{}", real(*radius)))?;
                ("SweptSolid", self.step.add("IFCEXTRUDEDAREASOLID", &format!("{profile},{place},{},{}", self.c.z_axis, real(*height)))?)
            }
            Solid::Crown { at, shape } => {
                let half = ring(&mut self.step, &shape.profile())?;
                let profile = self.step.add("IFCARBITRARYCLOSEDPROFILEDEF", &format!(".AREA.,$,{half}"))?;
                let o = point(&mut self.step, *at)?;
                let normal = self.step.add("IFCDIRECTION", "(0.,-1.,0.)")?;
                let horizontal = self.step.add("IFCDIRECTION", "(1.,0.,0.)")?;
                let place = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{o},{normal},{horizontal}"))?;
                let centre = point(&mut self.step, [0.0; 3])?;
                let vertical = self.step.add("IFCDIRECTION", "(0.,1.,0.)")?;
                let axis = self.step.add("IFCAXIS1PLACEMENT", &format!("{centre},{vertical}"))?;
                ("SweptSolid", self.step.add("IFCREVOLVEDAREASOLID", &format!("{profile},{place},{axis},{}", real(std::f64::consts::TAU)))?)
            }
            Solid::Surface { points, triangles } | Solid::Swept { points, triangles } => {
                let list = self.step.add("IFCCARTESIANPOINTLIST3D", &format!("{},$", coord_list(points)))?;
                ("Tessellation", self.step.add("IFCTRIANGULATEDFACESET", &format!("{list},$,{},{},$", if matches!(s, Solid::Swept { .. }) { ".T." } else { ".F." }, index_list(triangles)))?)
            }
        })
    }

    fn typed_pset(&mut self, object: Uuid, key: &str, name: &str, props: &[things_ifc::Property], owner: Id) -> io::Result<()> {
        let mut ids = Vec::with_capacity(props.len());
        for p in props {
            let value = match &p.value {
                Some(Measure::Length(v)) => format!("IFCLENGTHMEASURE({})", real(*v)),
                Some(Measure::Area(v)) => format!("IFCAREAMEASURE({})", real(*v)),
                Some(Measure::Volume(v)) => format!("IFCVOLUMEMEASURE({})", real(*v)),
                Some(Measure::Angle(v)) => format!("IFCPLANEANGLEMEASURE({})", real(*v)),
                Some(Measure::Number(v)) => format!("IFCREAL({})", real(*v)),
                Some(Measure::Text(t)) => format!("IFCTEXT({})", text(t)),
                Some(Measure::Label(t)) if t.chars().count() <= LONGEST_LABEL => format!("IFCLABEL({})", text(t)),
                Some(Measure::Label(t)) => format!("IFCTEXT({})", text(t)),
                None => "$".into(),
            };
            let note = if p.note.is_empty() { "$".to_string() } else { text(&p.note) };
            ids.push(self.step.add("IFCPROPERTYSINGLEVALUE", &format!("{},{note},{value},$", text(&p.name)))?);
        }
        if ids.is_empty() {
            return Ok(());
        }
        let g = self.guid(object, &format!("pset:{key}"));
        let set = self.step.add("IFCPROPERTYSET", &format!("{g},$,{},$,{}", text(name), refs(&ids)))?;
        let g = self.guid(object, &format!("rel:{key}"));
        self.step.add("IFCRELDEFINESBYPROPERTIES", &format!("{g},$,$,$,({owner}),{set}")).map(|_| ())
    }

    fn quantities(&mut self, object: Uuid, amounts: &[things_ifc::Property], owner: Id) -> io::Result<()> {
        let mut ids = Vec::with_capacity(amounts.len());
        for amount in amounts {
            let (class, value) = match amount.value {
                Some(Measure::Length(v)) => ("IFCQUANTITYLENGTH", v),
                Some(Measure::Area(v)) => ("IFCQUANTITYAREA", v),
                _ => continue,
            };
            ids.push(self.step.add(class, &format!("{},$,$,{},$", text(&amount.name), real(value)))?);
        }
        if ids.is_empty() {
            return Ok(());
        }
        let g = self.guid(object, "quantities");
        let set = self.step.add("IFCELEMENTQUANTITY", &format!("{g},$,'OpenInfra_Quantities',$,'measured in plan',{}", refs(&ids)))?;
        let g = self.guid(object, "rel:quantities");
        self.step.add("IFCRELDEFINESBYPROPERTIES", &format!("{g},$,$,$,({owner}),{set}")).map(|_| ())
    }

    fn thing(&mut self, el: &things_ifc::Element, report: &mut Report) -> io::Result<(Id, bool)> {
        let doc = self.src.doc;
        let shapes: Vec<&EntityType> = el.handles.iter().filter_map(|h| doc.get_entity(*h)).collect();
        let Some(first) = shapes.first().copied() else { return Err(io::Error::other(format!("{}: no shape", el.id))) };
        let layer = first.common().layer.clone();
        let rgb = self.colour(first);
        let mut reps: BTreeMap<(&'static str, &'static str), Vec<Id>> = BTreeMap::new();
        match &el.plan {
            Plan::Shapes => {
                for e in &shapes {
                    let Ok(geo) = geometry(e, &self.fr) else { continue };
                    for (k, item) in self.items(e, &geo, true, true)? {
                        reps.entry(k).or_default().push(item);
                    }
                }
            }
            Plan::Point(at) => {
                for (k, item) in self.items(first, &Geo::Point(*at, None), true, true)? {
                    reps.entry(k).or_default().push(item);
                }
            }
            Plan::Circle { at, radius } => {
                let o = self.point2(*at)?;
                let place = self.step.add("IFCAXIS2PLACEMENT2D", &format!("{o},$"))?;
                let item = self.step.add("IFCCIRCLE", &format!("{place},{}", real(*radius)))?;
                let s = self.curve_style(rgb)?;
                self.style(item, s)?;
                self.layer_items.entry(layer.clone()).or_default().push(item);
                reps.entry(("FootPrint", "Curve2D")).or_default().push(item);
            }
        }
        if let Some(points) = el.unsized_stem() {
            let axis = Geo::Curve { pts: points.to_vec(), mids: vec![None], closed: false };
            for (key, item) in self.items(first, &axis, true, false)? {
                reps.entry(key).or_default().push(item);
            }
        }
        match &el.body {
            Ok(solids) => {
                let s = self.surface_style(rgb, 0)?;
                let mut kinds = Vec::with_capacity(solids.len());
                let mut items = Vec::with_capacity(solids.len());
                for solid in solids {
                    let (ty, item) = self.solid(solid)?;
                    self.style(item, s)?;
                    self.layer_items.entry(layer.clone()).or_default().push(item);
                    kinds.push(ty);
                    items.push(item);
                }
                if !items.is_empty() {
                    reps.entry(("Body", body_kind(&kinds))).or_default().extend(items);
                }
            }
            Err(why) if el.standing.is_some() => *report.without_body.entry(format!("{why}; {}", crate::lang::tr("de vorm boven de voet staat in het type", "its shape above its foot is in its type"))).or_insert(0) += 1,
            Err(why) => *report.without_body.entry(why.clone()).or_insert(0) += 1,
        }
        let flat = !reps.contains_key(&("Axis", "Curve3D")) && !reps.contains_key(&("FootPrint", "Curve3D"));
        let placement = match el.symbol.as_ref().filter(|_| flat) {
            Some(at) => self.placement_at(at.level)?,
            None => self.c.placement,
        };
        let plan = self.c.plan;
        let shape = self.shape_in(&reps, plan)?;
        let g = self.gid(el.id);
        let description = format!("DWG {}", el.handles.iter().take(8).map(|h| handle_text(*h)).collect::<Vec<_>>().join(" "));
        let head = format!("{g},$,{},{},{},{},{shape}", text(&el.name), text(&description), text(&el.object_type), placement);
        let predefined = el.predefined.as_ref().map_or_else(|| "$".to_string(), |p| format!(".{p}."));
        let spatial = facility(&el.class, &predefined);
        let id = match &spatial {
            Some(rest) => self.step.add(&el.class.to_ascii_uppercase(), &format!("{head},{rest}"))?,
            None => {
                let (has_tag, has_type) = tail(&el.class);
                let mut args = head;
                if has_tag {
                    args.push_str(&format!(",{}", text(&handle_text(el.handles[0]))));
                }
                if has_type {
                    args.push_str(&format!(",{predefined}"));
                }
                self.step.add(&el.class.to_ascii_uppercase(), &args)?
            }
        };
        if let (Err(_), Some(solids)) = (&el.body, &el.standing) {
            self.stand(el, solids, id, rgb, &layer)?;
        }
        *report.classes.entry(el.class.clone()).or_insert(0) += 1;
        *report.things.entry(el.kind.clone()).or_insert(0) += 1;
        self.typed_pset(el.id, "kind", &el.pset, &el.values, id)?;
        self.typed_pset(el.id, "source", "OpenInfra_Source", &el.source, id)?;
        self.quantities(el.id, &el.quantities, id)?;
        Ok((id, spatial.is_some()))
    }

    fn placement_at(&mut self, level: f64) -> io::Result<Id> {
        let origin = self.step.add("IFCCARTESIANPOINT", &format!("(0.,0.,{})", coord(level)))?;
        let axes = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{origin},$,$"))?;
        self.step.add("IFCLOCALPLACEMENT", &format!("{},{axes}", self.c.placement))
    }

    fn stand(&mut self, el: &things_ifc::Element, solids: &[things_ifc::Solid], occurrence: Id, rgb: (u8, u8, u8), layer: &str) -> io::Result<()> {
        let key = format!("{} {:?} {solids:?}", el.class, el.predefined);
        if let Some((_, members)) = self.standing.get_mut(&key) {
            members.push(occurrence);
            return Ok(());
        }
        let style = self.surface_style(rgb, 0)?;
        let mut items = Vec::with_capacity(solids.len());
        let mut kinds = Vec::with_capacity(solids.len());
        for solid in solids {
            let (ty, item) = self.solid(solid)?;
            self.style(item, style)?;
            self.layer_items.entry(layer.to_string()).or_default().push(item);
            items.push(item);
            kinds.push(ty);
        }
        let kind = body_kind(&kinds);
        let top = solids
            .iter()
            .map(|s| match s {
                things_ifc::Solid::Cylinder { at, height, .. } => at[2] + height,
                things_ifc::Solid::Crown { at, shape } => at[2] + shape.half_height,
                _ => 0.0,
            })
            .fold(0.0, f64::max);
        let shape = self.step.add("IFCSHAPEREPRESENTATION", &format!("{},'Body','{kind}',{}", self.c.body, refs(&items)))?;
        let map = self.step.add("IFCREPRESENTATIONMAP", &format!("{},{shape}", self.c.world))?;
        let g = self.drawing_guid(&format!("type:{key}"));
        let name = format!("{}, {} m above its foot, at no known level", el.object_type, (top * 100.0).round() / 100.0);
        let predefined = el.predefined.as_ref().map_or_else(|| ".NOTDEFINED.".to_string(), |p| format!(".{p}."));
        let ty = self.step.add(&format!("{}TYPE", el.class.to_ascii_uppercase()), &format!("{g},$,{},$,$,$,({map}),$,$,{predefined}", text(&name)))?;
        self.standing.insert(key, (ty, vec![occurrence]));
        Ok(())
    }

    fn standing_types(&mut self) -> io::Result<()> {
        let standing = std::mem::take(&mut self.standing);
        if standing.is_empty() {
            return Ok(());
        }
        let mut types = Vec::with_capacity(standing.len());
        for (key, (ty, members)) in standing {
            let g = self.drawing_guid(&format!("rel:type:{key}"));
            self.step.add("IFCRELDEFINESBYTYPE", &format!("{g},$,$,$,{},{ty}", refs(&members)))?;
            types.push(ty);
        }
        let g = self.drawing_guid("rel:project-types");
        self.step.add("IFCRELDECLARES", &format!("{g},$,$,$,{},{}", self.project, refs(&types))).map(|_| ())
    }

    fn contain(&mut self, guid: &str, members: &[Id], structure: Id) -> io::Result<()> {
        self.step.add("IFCRELCONTAINEDINSPATIALSTRUCTURE", &format!("{guid},$,$,$,{},{structure}", refs(members))).map(|_| ())
    }

    fn point2(&mut self, p: [f64; 2]) -> io::Result<Id> {
        self.step.add("IFCCARTESIANPOINT", &format!("({},{})", coord(p[0]), coord(p[1])))
    }

    fn placement2(&mut self, p: [f64; 2], dir: f64) -> io::Result<Id> {
        let pt = self.point2(p)?;
        let d = self.step.add("IFCDIRECTION", &format!("({},{})", real(dir.cos()), real(dir.sin())))?;
        self.step.add("IFCAXIS2PLACEMENT2D", &format!("{pt},{d}"))
    }

    fn curve_segment(&mut self, transition: &str, place: Id, length: f64, parent: Id) -> io::Result<Id> {
        self.step.add("IFCCURVESEGMENT", &format!(".{transition}.,{place},IFCLENGTHMEASURE(0.),IFCLENGTHMEASURE({}),{parent}", real(length)))
    }

    fn alignment(&mut self, e: &EntityType, al: &Alignment, data: &Data, pvis: Option<&[Pvi]>) -> io::Result<Option<Id>> {
        let mut h: Vec<HSeg> = alignment::horizontal(al, self.fr.f);
        if h.is_empty() {
            return Ok(None);
        }
        for s in h.iter_mut() {
            s.start = [s.start[0] + self.fr.dx, s.start[1] + self.fr.dy];
        }
        let v: Vec<VSeg> = pvis.map(alignment::vertical).unwrap_or_default();
        let handle = handle_text(e.common().handle);
        let object = self.ids.get(e.common().handle).element();

        let mut segs = Vec::new();
        for (i, s) in h.iter().enumerate() {
            let next = h.get(i + 1).cloned().unwrap_or_else(|| {
                let (p, d) = s.end();
                HSeg::new(p, d, 0.0, 0.0)
            });
            let place = self.placement2(s.start, s.dir)?;
            if let Some((a, t0)) = s.clothoid() {
                let parent = self.step.add("IFCCLOTHOID", &format!("{},{}", self.c.identity2, real(a)))?;
                segs.push(self.step.add(
                    "IFCCURVESEGMENT",
                    &format!(".{}.,{place},IFCLENGTHMEASURE({}),IFCLENGTHMEASURE({}),{parent}", alignment::transition(s, &next), real(t0), real(s.length)),
                )?);
                continue;
            }
            let (parent, length) = if s.is_line() {
                (self.c.line2, s.length)
            } else {
                (self.step.add("IFCCIRCLE", &format!("{},{}", self.c.identity2, real(s.radius.abs())))?, s.length * s.radius.signum())
            };
            segs.push(self.curve_segment(alignment::transition(s, &next), place, length, parent)?);
        }
        let (end, end_dir) = h.last().unwrap().end();
        let place = self.placement2(end, end_dir)?;
        segs.push(self.curve_segment("DISCONTINUOUS", place, 0.0, self.c.line2)?);
        let composite = self.step.add("IFCCOMPOSITECURVE", &format!("{},.F.", refs(&segs)))?;

        let mut reps = Vec::new();
        if v.is_empty() {
            reps.push(self.step.add("IFCSHAPEREPRESENTATION", &format!("{},'Axis','Curve2D',({composite})", self.c.axis))?);
        } else {
            let mut vsegs = Vec::new();
            for (i, s) in v.iter().enumerate() {
                let transition = v.get(i + 1).map(|n| alignment::vertical_transition(s, n)).unwrap_or("CONTSAMEGRADIENT");
                let angle = s.g0.atan();
                let place = self.placement2([s.start, s.z], angle)?;
                let (parent, length) = match s.kind {
                    VKind::Gradient => (self.c.line2, s.length / angle.cos()),
                    VKind::Parabola => {
                        let c = (s.g1 - s.g0) / (2.0 * s.length);
                        let curve = self.step.add("IFCPOLYNOMIALCURVE", &format!("{},(0.,1.),{},$", self.c.identity2, step::reals(&[s.z, s.g0, c])))?;
                        (curve, alignment::parabola_length(s.g0, c, s.length))
                    }
                };
                vsegs.push(self.curve_segment(transition, place, length, parent)?);
            }
            let last = v.last().unwrap();
            let place = self.placement2([last.start + last.length, last.end_z()], last.g1.atan())?;
            vsegs.push(self.curve_segment("DISCONTINUOUS", place, 0.0, self.c.line2)?);
            let gradient = self.step.add("IFCGRADIENTCURVE", &format!("{},.F.,{composite},$", refs(&vsegs)))?;
            reps.push(self.step.add("IFCSHAPEREPRESENTATION", &format!("{},'FootPrint','Curve2D',({composite})", self.c.axis))?);
            reps.push(self.step.add("IFCSHAPEREPRESENTATION", &format!("{},'Axis','Curve3D',({gradient})", self.c.axis))?);
        }
        let shape = self.step.add("IFCPRODUCTDEFINITIONSHAPE", &format!("$,$,{}", refs(&reps)))?;
        let name = if al.name.is_empty() { format!("{} {handle}", crate::lang::tr("As", "Alignment")) } else { al.name.clone() };
        let g = self.gid(object);
        let alignment = self.step.add("IFCALIGNMENT", &format!("{g},$,{},{},$,{},{shape},$", text(&name), text(&format!("DWG {handle}")), self.c.placement))?;

        let g = self.guid(object, "horizontal");
        let horizontal = self.step.add("IFCALIGNMENTHORIZONTAL", &format!("{g},$,$,$,$,$,$"))?;
        let mut layouts = vec![horizontal];
        let numbers = Alignment::seg_numbers(e);
        let mut hs = Vec::new();
        for (i, s) in numbers.iter().zip(h.iter().chain(std::iter::once(&HSeg::new(end, end_dir, 0.0, 0.0)))) {
            let p = self.point2(s.start)?;
            let dp = self.step.add(
                "IFCALIGNMENTHORIZONTALSEGMENT",
                &format!("$,$,{p},{},{},{},{},$,.{}.", real(s.dir.rem_euclid(std::f64::consts::TAU)), real(s.radius), real(s.end_radius), real(s.length), s.kind()),
            )?;
            let g = self.guid(object, &format!("h{i}"));
            hs.push(self.step.add("IFCALIGNMENTSEGMENT", &format!("{g},$,$,$,$,$,$,{dp}"))?);
        }
        let g = self.guid(object, "hnest");
        self.step.add("IFCRELNESTS", &format!("{g},$,$,$,{horizontal},{}", refs(&hs)))?;
        if !v.is_empty() {
            let g = self.guid(object, "vertical");
            let vertical = self.step.add("IFCALIGNMENTVERTICAL", &format!("{g},$,$,$,$,$,$"))?;
            layouts.push(vertical);
            let last = v.last().unwrap().clone();
            let end_seg = VSeg { kind: VKind::Gradient, start: last.start + last.length, length: 0.0, z: last.end_z(), g0: last.g1, g1: last.g1 };
            let mut vs = Vec::new();
            for (i, s) in v.iter().chain(std::iter::once(&end_seg)).enumerate() {
                let radius = s.radius().map(real).unwrap_or_else(|| "$".into());
                let dp = self.step.add(
                    "IFCALIGNMENTVERTICALSEGMENT",
                    &format!("$,$,{},{},{},{},{},{radius},.{}.", real(s.start), real(s.length), real(s.z), real(s.g0), real(s.g1), s.kind_name()),
                )?;
                let g = self.guid(object, &format!("v{i}"));
                vs.push(self.step.add("IFCALIGNMENTSEGMENT", &format!("{g},$,$,$,$,$,$,{dp}"))?);
            }
            let g = self.guid(object, "vnest");
            self.step.add("IFCRELNESTS", &format!("{g},$,$,$,{vertical},{}", refs(&vs)))?;
        }
        let (speed, given) = (get(data, "snelheid_kmh"), get(data, CANT_APPLIED));
        let is_track = speed.or(given).is_some() && crate::civiel::spoor::why_its_cant_is_left_out(e).is_none();
        let speed_kmh = speed.and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let cant = is_track.then(|| crate::civiel::spoor::cant_segments(al, self.fr.f, speed_kmh, given.unwrap_or_default())).unwrap_or_default();
        if let Some(last) = cant.last().cloned() {
            let g = self.guid(object, "cant");
            let layout = self.step.add("IFCALIGNMENTCANT", &format!("{g},$,$,$,$,$,$,{}", real(crate::civiel::spoor::RAIL_HEAD_DISTANCE)))?;
            layouts.push(layout);
            let end_seg = crate::civiel::spoor::CantSeg { s0: last.s0 + last.len, len: 0.0, d0: last.d1, d1: last.d1, side: last.side };
            let mut cs = Vec::new();
            for (i, c) in numbers.iter().zip(cant.iter().chain(std::iter::once(&end_seg))) {
                let rails = |d: f64| if c.side > 0.0 { (0.0, d / 1000.0) } else if c.side < 0.0 { (d / 1000.0, 0.0) } else { (0.0, 0.0) };
                let ((l0, r0), (l1, r1)) = (rails(c.d0), rails(c.d1));
                let linear = (c.d1 - c.d0).abs() > 1e-9;
                let ends = if linear { (real(l1), real(r1)) } else { ("$".to_string(), "$".to_string()) };
                let dp = self.step.add(
                    "IFCALIGNMENTCANTSEGMENT",
                    &format!("$,$,{},{},{},{},{},{},.{}.", real(c.s0), real(c.len), real(l0), ends.0, real(r0), ends.1, if linear { "LINEARTRANSITION" } else { "CONSTANTCANT" }),
                )?;
                let g = self.guid(object, &format!("c{i}"));
                cs.push(self.step.add("IFCALIGNMENTSEGMENT", &format!("{g},$,$,$,$,$,$,{dp}"))?);
            }
            let g = self.guid(object, "cnest");
            self.step.add("IFCRELNESTS", &format!("{g},$,$,$,{layout},{}", refs(&cs)))?;
        }
        let g = self.guid(object, "layouts");
        self.step.add("IFCRELNESTS", &format!("{g},$,$,$,{alignment},{}", refs(&layouts)))?;

        let along = self.step.add("IFCPOINTBYDISTANCEEXPRESSION", &format!("IFCLENGTHMEASURE(0.),$,$,$,{composite}"))?;
        let linear = self.step.add("IFCAXIS2PLACEMENTLINEAR", &format!("{along},$,$"))?;
        let s0 = h[0].start;
        let z0 = v.first().map(|s| s.z).unwrap_or(0.0);
        let p0 = self.step.add("IFCCARTESIANPOINT", &format!("({},{},{})", coord(s0[0]), coord(s0[1]), coord(z0)))?;
        let d0 = self.step.add("IFCDIRECTION", &format!("({},{},0.)", real(h[0].dir.cos()), real(h[0].dir.sin())))?;
        let cart = self.step.add("IFCAXIS2PLACEMENT3D", &format!("{p0},{},{d0}", self.c.z_axis))?;
        let lp = self.step.add("IFCLINEARPLACEMENT", &format!("$,{linear},{cart}"))?;
        let stations = al.stationing(self.fr.f);
        let g = self.guid(object, "referent");
        let referent = self.step.add("IFCREFERENT", &format!("{g},$,{},$,$,{lp},$,.STATION.", text(&stations.shown(0.0))))?;
        let station = self.step.add("IFCPROPERTYSINGLEVALUE", &format!("'Station',$,IFCLENGTHMEASURE({}),$", real(al.start)))?;
        let g = self.guid(object, "stationing");
        let pset = self.step.add("IFCPROPERTYSET", &format!("{g},$,'Pset_Stationing',$,({station})"))?;
        let g = self.guid(object, "stationing-rel");
        self.step.add("IFCRELDEFINESBYPROPERTIES", &format!("{g},$,$,$,({referent}),{pset}"))?;
        let mut referents = vec![referent];
        for (i, (_, back, equation)) in stations.equations().into_iter().enumerate() {
            let along = self.step.add("IFCPOINTBYDISTANCEEXPRESSION", &format!("IFCLENGTHMEASURE({}),$,$,$,{composite}", real(equation.s)))?;
            let linear = self.step.add("IFCAXIS2PLACEMENTLINEAR", &format!("{along},$,$"))?;
            let lp = self.step.add("IFCLINEARPLACEMENT", &format!("$,{linear},$"))?;
            let g = self.guid(object, &format!("equation{i}"));
            let referent = self.step.add("IFCREFERENT", &format!("{g},$,{},$,$,{lp},$,.STATION.", text(&stations.shown(equation.s))))?;
            let incoming = self.step.add("IFCPROPERTYSINGLEVALUE", &format!("'IncomingStation',$,IFCLENGTHMEASURE({}),$", real(back)))?;
            let station = self.step.add("IFCPROPERTYSINGLEVALUE", &format!("'Station',$,IFCLENGTHMEASURE({}),$", real(equation.ahead)))?;
            let increasing = self.step.add("IFCPROPERTYSINGLEVALUE", &format!("'HasIncreasingStation',$,IFCBOOLEAN({}),$", if equation.down { ".F." } else { ".T." }))?;
            let g = self.guid(object, &format!("equation{i}-stationing"));
            let pset = self.step.add("IFCPROPERTYSET", &format!("{g},$,'Pset_Stationing',$,({incoming},{station},{increasing})"))?;
            let g = self.guid(object, &format!("equation{i}-stationing-rel"));
            self.step.add("IFCRELDEFINESBYPROPERTIES", &format!("{g},$,$,$,({referent}),{pset}"))?;
            referents.push(referent);
        }
        let g = self.guid(object, "referents");
        self.step.add("IFCRELNESTS", &format!("{g},$,$,$,{alignment},{}", refs(&referents)))?;

        let layer = e.common().layer.clone();
        let ln = nlcs::parse_layer(&layer).ok();
        self.psets(object, "", alignment, &layer, ln.as_ref(), data)?;
        self.layer_items.entry(layer).or_default().push(composite);
        Ok(Some(alignment))
    }
}

struct Ground {
    index: usize,
    object: Uuid,
    bbox: [f64; 4],
    tin: Tin,
}

fn boxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

#[derive(Default)]
struct RoadParts {
    parts: Vec<(String, &'static str, Vec<Id>)>,
    members: Vec<Id>,
    cuts: Vec<(usize, Id, Uuid)>,
    axis: String,
}

impl RoadParts {
    fn join(&mut self, other: RoadParts) {
        for (name, kind, members) in other.parts {
            match self.parts.iter_mut().find(|p| p.1 == kind) {
                Some(part) => part.2.extend(members),
                None => self.parts.push((name, kind, members)),
            }
        }
        self.members.extend(other.members);
        self.cuts.extend(other.cuts);
        if self.axis.is_empty() {
            self.axis = other.axis;
        }
    }
}

impl<W: Write> Exporter<'_, W> {
    fn corridor_grounds<'a>(&self, gr: &Group, design: &Tin, grounds: &'a [Ground]) -> Result<Vec<&'a Ground>, String> {
        let mut selected: Vec<&Ground> = Vec::new();
        let mut heights = HeightReferences::default();
        for g in grounds.iter().filter(|g| boxes_overlap(gr.bbox, g.bbox) && surfaces_overlap(design, &g.tin)) {
            if selected.iter().any(|other| boxes_overlap(g.bbox, other.bbox) && overlap_within(design, &g.tin, &other.tin)) {
                return Err(crate::lang::tr("overlappende terreinen onder de weg", "overlapping terrains under the road").into());
            }
            heights.add(g.tin.reference.clone());
            selected.push(g);
        }
        if !selected.is_empty() {
            for e in gr.handles.iter().filter_map(|&h| self.src.doc.get_entity(h)) {
                heights.include(e);
            }
            heights.for_calculation()?;
        }
        Ok(selected)
    }

    fn corridor_parts(&mut self, gr: &Group, m: &Merged, surface: Uuid, grounds: &[Ground], report: &mut Report) -> io::Result<Option<RoadParts>> {
        use corridor::{Edges, Part};
        let tr = crate::lang::tr;
        let (doc, fr) = (self.src.doc, self.fr);
        let Some(axis_name) = get(&gr.data, "as").map(str::to_string) else { return Ok(None) };
        let road = gr.road.as_deref().map(|r| crate::civiel::corridor::from_index_key(r).0.to_string()).unwrap_or_default();
        let axis_handle = get(&gr.data, "as_handle").map(str::to_ascii_uppercase);
        let al = doc
            .model_space_entities()
            .filter(|e| matches!(e, EntityType::LwPolyline(_)) && e.common().layer.contains("-AM-AS-"))
            .filter(|e| match &axis_handle {
                Some(h) => handle_text(e.common().handle) == *h,
                None => {
                    let d = attributes(crate::object_data::data(e));
                    get(&d, "as") == Some(axis_name.as_str()) && ["verschuiving_m", "corridor", "ontwerpprofiel", "lengteprofiel"].iter().all(|k| get(&d, k).is_none())
                }
            })
            .find_map(Alignment::from_entity);
        let Some(al) = al else { return Ok(None) };
        let axis_name = axis_handle.unwrap_or(axis_name);
        let to_drawing = |p: &[f64; 3]| [(p[0] - fr.dx) * fr.f, (p[1] - fr.dy) * fr.f];
        let mut edges = Edges::default();
        for e in doc.model_space_entities() {
            let EntityType::Polyline3D(p) = e else { continue };
            let Some(v) = p.vertices.first() else { continue };
            let q = fr.p(v.position.x, v.position.y, v.position.z);
            let key = ((q[0] * 1000.0).round() as i64, (q[1] * 1000.0).round() as i64, (q[2] * 1000.0).round() as i64);
            if m.index.contains_key(&key) {
                edges.add(&e.common().layer, al.station_offset([v.position.x, v.position.y]).1 / fr.f);
            }
        }
        let mut tris = m.tris.clone();
        corridor::upward(&m.verts, &mut tris);
        let parts: Vec<Part> = tris
            .iter()
            .map(|t| {
                let c = t.iter().fold([0.0; 3], |s, i| [s[0] + m.verts[*i][0] / 3.0, s[1] + m.verts[*i][1] / 3.0, 0.0]);
                edges.part(al.station_offset(to_drawing(&c)).1 / fr.f)
            })
            .collect();
        let is_road = edges.pavement.is_some();
        let layer = gr.layer.clone();
        let mut out = RoadParts { parts: Vec::new(), members: Vec::new(), cuts: Vec::new(), axis: axis_name };
        let body = |x: &mut Self, pts: &[[f64; 3]], tris: &[[usize; 3]], closed: Option<bool>, rgb: (u8, u8, u8), transparency: u8| -> io::Result<String> {
            let list = x.step.add("IFCCARTESIANPOINTLIST3D", &format!("{},$", coord_list(pts)))?;
            let closed = closed.map(|c| if c { ".T." } else { ".F." }).unwrap_or("$");
            let item = x.step.add("IFCTRIANGULATEDFACESET", &format!("{list},$,{closed},{},$", index_list(tris)))?;
            let s = x.surface_style(rgb, transparency)?;
            x.style(item, s)?;
            x.layer_items.entry(layer.clone()).or_default().push(item);
            let mut reps = BTreeMap::new();
            reps.insert(("Body", "Tessellation"), vec![item]);
            x.shape(&reps)
        };
        struct Course {
            want: &'static [Part],
            id: &'static str,
            name: &'static str,
            kind: &'static str,
            rgb: (u8, u8, u8),
            part_kind: &'static str,
        }
        let courses = [
            Course { want: &[Part::Pavement], id: "deklaag", name: tr("Verharding bovenvlak", "Pavement surface"), kind: "PAVEMENT", rgb: (72, 72, 78), part_kind: "CARRIAGEWAY" },
            Course {
                want: &[Part::Shoulder, Part::Crest],
                id: "berm",
                name: if is_road { tr("Berm", "Shoulder") } else { tr("Kruin", "Crest") },
                kind: "PROTECTION",
                rgb: (112, 158, 82),
                part_kind: "SOFTSHOULDER",
            },
            Course { want: &[Part::Slope], id: "talud", name: tr("Talud", "Slope"), kind: "PROTECTION", rgb: (136, 176, 96), part_kind: "ROADSIDE" },
        ];
        for Course { want, id, name, kind, rgb, part_kind } in courses {
            let (pts, t) = corridor::part_mesh(&m.verts, &tris, &parts, want);
            if t.is_empty() {
                continue;
            }
            let shape = body(self, &pts, &t, Some(false), rgb, 0)?;
            let g = self.guid(surface, &format!("el:{id}"));
            let course = self.element(&g, &class("IfcCourse", Some(kind), None), name, &road, None, &shape)?;
            *report.classes.entry("IfcCourse".into()).or_insert(0) += 1;
            let element = if kind == "PAVEMENT" {
                let desc = tr("rijstroken (alleen het bovenvlak; het sjabloon heeft geen opbouw)", "lanes (top surface only; the assembly has no layer build-up)");
                let g = self.guid(surface, "el:verharding");
                let pavement = self.element(&g, &class("IfcPavement", Some("FLEXIBLE"), None), tr("Verharding", "Pavement"), desc, None, "$")?;
                let g = self.guid(surface, "rel:verharding");
                self.step.add("IFCRELAGGREGATES", &format!("{g},$,$,$,{pavement},({course})"))?;
                *report.classes.entry("IfcPavement".into()).or_insert(0) += 1;
                self.psets(surface, "verharding:", pavement, &gr.layer, gr.ln.as_ref(), &gr.data)?;
                pavement
            } else {
                course
            };
            if is_road {
                let part_name = match part_kind {
                    "CARRIAGEWAY" => tr("Rijbaan", "Carriageway"),
                    "SOFTSHOULDER" => tr("Berm", "Shoulder"),
                    _ => tr("Talud", "Slope"),
                };
                out.parts.push((part_name.to_string(), part_kind, vec![element]));
            } else {
                out.members.push(element);
            }
        }
        if grounds.is_empty() {
            return Ok(Some(out));
        }
        let Some(design) = corridor::design_surface(&m.verts, &tris, fr) else { return Ok(Some(out)) };
        let selected = match self.corridor_grounds(gr, &design, grounds) {
            Ok(selected) => selected,
            Err(reason) => {
                let message = format!("{} {road} ({reason})", tr("Grondverzet", "Earthworks"));
                *report.skipped.entry(message).or_default() += 1;
                return Ok(Some(out));
            }
        };
        for ground in selected {
            let key = format!("{}:", ground.object);
            for (fill, b) in [true, false].into_iter().zip(corridor::earth_bodies(&design, &ground.tin, fr)) {
                if b.triangles.is_empty() {
                    continue;
                }
                let (id, name, ifc, kind, rgb) = if fill {
                    ("ophoging", if is_road { tr("Ophoging", "Fill") } else { tr("Dijklichaam", "Dike body") }, "IfcEarthworksFill", "EMBANKMENT", (170, 128, 86))
                } else {
                    ("ontgraving", tr("Ontgraving", "Cut"), "IfcEarthworksCut", "CUT", (204, 120, 64))
                };
                let shape = body(self, &b.points, &b.triangles, Some(b.closed), rgb, 100)?;
                let desc = tr("tussen het ontwerp en het bestaande maaiveld", "between the design and the existing ground");
                let role = format!("{key}{id}");
                let g = self.guid(surface, &format!("el:{role}"));
                let e = self.element(&g, &class(ifc, Some(kind), None), name, desc, None, &shape)?;
                let props: Data = vec![("Volume".into(), format!("{:.3}", b.volume)), ("Closed".into(), if b.closed { "true".into() } else { "false".into() })];
                self.pset(surface, &format!("{role}:earthworks"), "OpenInfra_Earthworks", &props, e)?;
                *report.classes.entry(ifc.into()).or_insert(0) += 1;
                if fill {
                    out.members.push(e);
                } else {
                    out.cuts.push((ground.index, e, identity::derive(surface, &format!("el:{role}"))));
                }
            }
        }
        Ok(Some(out))
    }

    fn road_parts(&mut self, lead: Uuid, road: Id, rp: &RoadParts, alignments: &HashMap<String, Id>, report: &mut Report) -> io::Result<()> {
        let mut parts = Vec::new();
        for (part_name, kind, members) in &rp.parts {
            let g = self.guid(lead, &format!("roadpart:{kind}"));
            let part = self.step.add("IFCROADPART", &format!("{g},$,{},$,$,{},$,$,$,.LONGITUDINAL.,.{kind}.", text(part_name), self.c.placement))?;
            let g = self.guid(lead, &format!("rel:roadpart:{kind}"));
            self.contain(&g, members, part)?;
            parts.push(part);
            *report.classes.entry("IfcRoadPart".into()).or_insert(0) += 1;
        }
        if !parts.is_empty() {
            let g = self.guid(lead, "rel:road-parts");
            self.step.add("IFCRELAGGREGATES", &format!("{g},$,$,$,{road},{}", refs(&parts)))?;
        }
        if let Some(al) = alignments.get(&rp.axis) {
            let g = self.guid(lead, "rel:positions");
            self.step.add("IFCRELPOSITIONS", &format!("{g},$,$,$,{al},({road})"))?;
        }
        Ok(())
    }
}

fn is_ring(l: &ocs_plugin_api::host::codec::LwPolyline) -> bool {
    let (Some(a), Some(b)) = (l.vertices.first(), l.vertices.last()) else { return false };
    l.vertices.len() >= 4 && (a.location.x - b.location.x).abs() < 1e-9 && (a.location.y - b.location.y).abs() < 1e-9
}

fn area(b: &[f64; 4]) -> f64 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

fn unique(seen: &mut HashSet<Uuid>, id: Uuid) -> String {
    let mut u = id;
    let mut n = 1;
    while !seen.insert(u) {
        u = identity::derive(id, &format!("#{n}"));
        n += 1;
    }
    step::compress(u.as_bytes())
}

fn handle_text(h: Handle) -> String {
    format!("{:X}", h.value())
}

fn rgb_args(c: (u8, u8, u8)) -> String {
    let f = |v: u8| real((v as f64 / 255.0 * 10000.0).round() / 10000.0);
    format!("{},{},{}", f(c.0), f(c.1), f(c.2))
}

fn value(v: &str) -> String {
    let t = v.replace(',', ".");
    let numeric = t.parse::<f64>().is_ok_and(f64::is_finite) && !(t.len() > 1 && t.starts_with('0') && !t.starts_with("0.")) && t.len() < 16 && !t.ends_with('.');
    if numeric {
        format!("IFCREAL({})", real(t.parse::<f64>().unwrap()))
    } else if v.chars().count() <= LONGEST_LABEL {
        format!("IFCLABEL({})", text(v))
    } else {
        format!("IFCTEXT({})", text(v))
    }
}

fn compound(deg: f64) -> String {
    let sign = if deg < 0.0 { -1 } else { 1 };
    let total = (deg.abs() * 3600.0 * 1e6).round() as i64;
    let (d, rest) = (total / 3_600_000_000, total % 3_600_000_000);
    let (m, rest) = (rest / 60_000_000, rest % 60_000_000);
    let (s, micro) = (rest / 1_000_000, rest % 1_000_000);
    format!("({},{},{},{})", sign * d, sign * m, sign * s, sign * micro)
}

fn layer_colours(doc: &CadDocument) -> HashMap<String, (u8, u8, u8)> {
    let mut out = HashMap::new();
    for l in doc.layers.iter() {
        if let Some(rgb) = l.color.rgb() {
            out.insert(l.name.clone(), rgb);
        }
    }
    let names: HashSet<String> = doc.model_space_entities().map(|e| e.common().layer.clone()).collect();
    for name in names {
        if out.contains_key(&name) {
            continue;
        }
        if let Some(rgb) = nlcs_colour(&name) {
            out.insert(name, rgb);
        }
    }
    out
}

fn nlcs_colour(layer: &str) -> Option<(u8, u8, u8)> {
    let ln = nlcs::parse_layer(layer).ok()?;
    let obj = nlcs::object_by_name(&ln.group, &ln.object)?;
    let element = match ln.element.as_str() {
        "S" => nlcs::Element::S,
        "T" => nlcs::Element::T,
        "A" => nlcs::Element::A,
        _ => nlcs::Element::G,
    };
    let spec = nlcs::layer(obj, ln.status, &ln.discipline, element);
    Some(spec.true_color.unwrap_or(spec.rgb))
}

pub struct Request {
    path: Option<PathBuf>,
    selection: bool,
    texts: bool,
    moved_into: Option<String>,
}

impl Request {
    pub fn of(a: &crate::civiel::api::Args) -> Request {
        Request {
            path: a.str("BESTAND").or_else(|| a.str("PAD")).map(PathBuf::from),
            selection: a.words.iter().any(|w| w.eq_ignore_ascii_case("SELECTIE") || w.eq_ignore_ascii_case("SELECTION")),
            texts: !a.str("TEKST").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "nee" | "no" | "0" | "uit")),
            moved_into: a.str("STELSEL").map(str::to_owned),
        }
    }

    fn spelled(&self, verb: &str) -> String {
        let path = self.path.as_ref().map(|path| format!(" BESTAND={}", crate::civiel::api::quoted(&path.to_string_lossy()))).unwrap_or_default();
        format!("{verb}{path}{}{}", if self.selection { " SELECTIE" } else { "" }, if self.texts { "" } else { " TEKST=nee" })
    }
}

pub fn command(verb: &str, request: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = crate::bridge::target().ok_or(crate::lang::tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no active drawing — click a button of the GIS tab in Open CAD Studio"))?;
    progress(crate::lang::tr("Tekening lezen…", "Reading the drawing…").into());
    let doc = crate::bridge::snapshot()?;
    let only = if request.selection {
        let s: HashSet<Handle> = crate::bridge::selection()?.into_iter().collect();
        if s.is_empty() {
            return Err(crate::lang::tr("selecteer eerst de objecten (of laat SELECTIE weg)", "select the objects first (or leave out SELECTIE)").into());
        }
        Some(s)
    } else {
        None
    };
    let site = crate::bridge::site();
    let name = t.doc_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "tekening".into());
    let wanted = |h: Handle| match &only {
        Some(chosen) => chosen.contains(&h),
        None => doc.get_entity(h).is_some_and(|e| crate::civiel::levering::superseded_by(e).is_none()),
    };
    let outside = if site.is_some() { herkomst::unresolved(&doc, site.as_ref(), t.unit_factor, &wanted) } else { Vec::new() };
    let confirmed = request.moved_into.as_deref().map(|system| herkomst::confirm(system, &outside, site.as_ref())).transpose()?.flatten();
    let without_location = (!outside.is_empty() && confirmed.is_none()).then(|| herkomst::why_no_system(&outside, site.as_ref(), &request.spelled(verb)));
    let path = request.path.clone().unwrap_or_else(|| crate::bridge::beside_drawing("IFC4X3.ifc"));
    progress(format!("IFC 4x3 → {}", path.display()));
    let drawing = crate::identity::DrawingId::read();
    let src = Source { doc: &doc, f: t.unit_factor, site: site.as_ref(), name, drawing: Some(drawing.id) };
    let (mut report, file) = stage(&src, &Options { only, no_texts: !request.texts, things: crate::settings::things(), without_location }, &path)?;
    report.confirmed = confirmed;
    let kept = drawing.keep()?;
    report.path = file.publish().inspect_err(|_| {
        if kept {
            drawing.forget();
        }
    })?;
    let stored = crate::identity::store(&report.identities);
    crate::civiel::api::note("identiteiten", stored.objects);
    if stored.refused > 0 {
        crate::civiel::api::note("identiteiten_niet_opgeslagen", stored.refused);
    }
    crate::civiel::api::note("bestand", report.path.to_string_lossy().into_owned());
    crate::civiel::api::note("klassen", serde_json::to_value(&report.classes).unwrap_or_default());
    crate::civiel::api::note("overgeslagen", serde_json::to_value(&report.skipped).unwrap_or_default());
    crate::civiel::api::note("assen", report.alignments);
    crate::civiel::api::note("instanties", report.instances);
    crate::civiel::api::note("crs", report.crs.clone().unwrap_or_default());
    if !report.datums.is_empty() {
        crate::civiel::api::note("hoogtestelsels", report.datums.clone());
    }
    if let Some(warning) = &report.height_warning {
        crate::civiel::api::note("waarschuwing", warning.clone());
    }
    let mut summary = report.summary();
    if stored.objects > 0 {
        summary.push_str(&format!("; {} {}", stored.objects, crate::lang::tr(
            "objecten kregen een vaste identiteit: sla de tekening op om die te bewaren",
            "objects got a persistent identity: save the drawing to keep them",
        )));
    } else if kept {
        summary.push_str(&format!("; {}", crate::lang::tr(
            "de tekening kreeg een vaste identiteit, waar de GlobalIds van het project en van objecten zonder eigen identiteit aan ontlenen: sla de tekening op om die te bewaren",
            "the drawing got a persistent identity, from which the GlobalIds of the project and of objects without an identity of their own follow: save the drawing to keep it",
        )));
    }
    if stored.refused > 0 {
        summary.push_str(&format!("; {} {} ({}). {}", stored.refused, crate::lang::tr(
            "objecten kregen geen vaste identiteit",
            "objects got no persistent identity",
        ), stored.why.unwrap_or_default(), crate::lang::tr(
            "Hun GlobalId in dit bestand hangt nog aan het handle: een volgende export kan ze een andere geven",
            "Their GlobalId in this file still depends on the handle: a later export can give them another",
        )));
    }
    Ok(summary)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::civiel::as_profiel::Transition;
    use crate::nlcs::{Element, Status};
    use ocs_plugin_api::host::codec::entities::{Mesh, MeshFace, Polyline3D, RasterImage};
    use ocs_plugin_api::host::codec::{LwPolyline, Point, Text, Vector2, Vector3};

    fn nl(group: &str, name: &str, el: Element, status: Status) -> String {
        nlcs::layer(nlcs::object_by_name(group, name).unwrap_or_else(|| panic!("{group} {name}")), status, "XX", el).name
    }

    fn on(mut e: EntityType, layer: &str, data: &[(&str, &str)]) -> EntityType {
        let c = e.common_mut();
        c.layer = layer.to_string();
        if !data.is_empty() {
            c.extended_data.add_record(crate::bridge::object_data(data.iter().map(|(k, v)| (*k, v.to_string()))));
        }
        e
    }

    fn lw(pts: &[[f64; 2]], closed: bool, elevation: f64) -> EntityType {
        let mut l = LwPolyline::new();
        for p in pts {
            l.add_point_with_bulge(Vector2::new(p[0], p[1]), 0.0);
        }
        l.is_closed = closed;
        l.elevation = elevation;
        EntityType::LwPolyline(l)
    }

    fn mesh(verts: &[[f64; 3]], faces: &[&[usize]], rgb: Option<(u8, u8, u8)>) -> EntityType {
        let mut m = Mesh::new();
        m.vertices = verts.iter().map(|p| Vector3::new(p[0], p[1], p[2])).collect();
        m.faces = faces.iter().map(|f| MeshFace::new(f.to_vec())).collect();
        if let Some((r, g, b)) = rgb {
            m.common.color = Color::Rgb { r, g, b };
        }
        EntityType::Mesh(m.into())
    }

    fn line3(pts: &[[f64; 3]]) -> EntityType {
        let mut p = Polyline3D::new();
        for q in pts {
            p.add_vertex(Vector3::new(q[0], q[1], q[2]));
        }
        EntityType::Polyline3D(p.into())
    }

    pub fn sample() -> CadDocument {
        let mut doc = CadDocument::new();
        let mut add = |e: EntityType| {
            doc.add_entity(e).unwrap();
        };
        let al = Alignment::from_layout(&[[0.0, 0.0], [100.0, 0.0], [180.0, 80.0]], &[60.0], &[Transition::Length(20.0)]).unwrap();
        let (poly, spirals) = al.to_polyline_data(0.001);
        let mut d: Vec<(&str, &str)> = vec![("as", "A1"), ("beginstation", "0.000")];
        d.extend(spirals.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        add(on(EntityType::LwPolyline(poly), &nl("AM", "AS", Element::G, Status::N), &d));
        let rail = Alignment::from_layout(&[[0.0, -200.0], [200.0, -200.0], [350.0, -120.0]], &[500.0], &[Transition::Length(40.0)]).unwrap();
        let (poly, spirals) = rail.to_polyline_data(0.001);
        let mut d: Vec<(&str, &str)> = vec![("as", "S1"), ("spoor", "S1"), ("snelheid_kmh", "80"), ("verkanting_mm", "100")];
        d.extend(spirals.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        add(on(EntityType::LwPolyline(poly), &nl("AM", "AS_SPOOR_TREIN", Element::G, Status::N), &d));
        add(on(lw(&[[900.0, 990.0], [1200.0, 990.0], [1200.0, 1050.0], [900.0, 1050.0]], true, 0.0), &nl("AL", "PROFIELBALK", Element::G, Status::N), &[("lengteprofiel", "Lengteprofiel A1")]));
        add(on(
            lw(&[[910.0, 1000.0], [1010.0, 1020.0], [1090.0, 1010.0]], false, 0.0),
            &nl("GW", "HOOGTE_AFWERKHOOGTE", Element::G, Status::N),
            &[("ontwerpprofiel", "Ontwerpprofiel A1"), ("as", "A1"), ("pvi", "0.000:10.000;100.000:12.000;180.000:11.000"), ("boog_m", "40")],
        ));
        add(on(lw(&[[910.0, 995.0], [1090.0, 998.0]], false, 0.0), &nl("GW", "MAAIVELD", Element::G, Status::B), &[]));
        add(on(lw(&[[1300.0, 990.0], [1360.0, 990.0], [1360.0, 1020.0], [1300.0, 1020.0], [1300.0, 990.0]], false, 0.0), &nl("AL", "PROFIELBALK", Element::G, Status::N), &[]));
        add(on(lw(&[[1330.0, 995.0], [1330.0, 1018.0]], false, 0.0), &nl("AM", "AS", Element::G, Status::N), &[]));
        add(on(lw(&[[1010.0, 1052.0], [1010.0, 1056.0]], false, 0.0), &nl("AM", "AS", Element::G, Status::N), &[]));
        add(on(line3(&[[0.0, 0.0, 10.0], [100.0, 0.0, 12.0]]), &nl("AM", "AS", Element::G, Status::N), &[("corridor", "Corridor A1"), ("as", "A1")]));
        add(on(mesh(&[[0.0, -20.0, 1.0], [200.0, -20.0, 1.5], [200.0, 100.0, 2.0], [0.0, 100.0, 1.2]], &[&[0, 1, 2], &[0, 2, 3]], None), &nl("OG", "TRIANGULATIE", Element::G, Status::B), &[("bron", "TIN")]));
        let pand = [("bron", "3D BAG LoD 2.2"), ("identificatie", "NL.IMBAG.Pand.0505100000012345"), ("bouwjaar", "1470"), ("maaiveld_m", "1.20")];
        let bebouwing = nl("OG", "BEBOUWING", Element::G, Status::B);
        add(on(mesh(&[[10.0, 10.0, 1.2], [20.0, 10.0, 1.2], [20.0, 10.0, 9.0], [10.0, 10.0, 9.0]], &[&[0, 1, 2, 3]], Some((200, 200, 190))), &bebouwing, &pand));
        add(on(mesh(&[[10.0, 10.0, 9.0], [20.0, 10.0, 9.0], [15.0, 15.0, 14.0]], &[&[0, 1, 2]], Some((160, 40, 30))), &bebouwing, &pand));
        add(on(line3(&[[0.0, 5.0, 0.4], [100.0, 5.0, 0.4]]), &nl("KL", "ET_LS", Element::G, Status::B), &[("thema", "laagspanning"), ("diameter", "0")]));
        add(on(lw(&[[0.0, 8.0], [100.0, 8.0]], false, 0.0), &nl("KL", "GAS_LD", Element::G, Status::B), &[("thema", "gasLageDruk"), ("materiaal", "PE")]));
        for (top, bottom, soil) in [(1.2, -3.0, "zand"), (-3.0, -8.5, "klei")] {
            add(on(
                mesh(&[[50.0, 50.0, top], [50.5, 50.0, top], [50.5, 50.0, bottom], [50.0, 50.0, bottom]], &[&[0, 1, 2, 3]], Some((230, 200, 80))),
                &nl("MO", "ONDERZOEK_SONDERING", Element::G, Status::B),
                &[("bron", "BRO CPT"), ("bro_id", "CPT000000012345"), ("grondsoort", soil)],
            ));
        }
        let mut pt = Point::new();
        pt.location = Vector3::new(30.0, 30.0, 1.25);
        add(on(EntityType::Point(pt), &nl("OG", "HOOGTEPUNT", Element::S, Status::B), &[("hoogte_nap", "1.250")]));
        add(on(lw(&[[0.0, 40.0], [60.0, 42.0], [120.0, 41.0]], false, 2.0), &nl("OG", "HOOGTELIJN_MAJOR", Element::G, Status::B), &[("hoogte_nap", "2.000")]));
        let label = Text::with_value("Grote Kerk \u{2014} Dordrecht".to_string(), Vector3::new(30.0, 32.0, 0.0)).with_height(2.0);
        add(on(EntityType::Text(label.into()), &nl("OG", "HOOGTEPUNT", Element::T, Status::B), &[]));
        add(on(lw(&[[0.0, -2.0], [100.0, -2.0], [100.0, 2.0], [0.0, 2.0]], true, 0.0), &nl("VH", "GESLOTENVERHARDING_ASFALT", Element::G, Status::B), &[("bron", "BGT"), ("lokaal_id", "G0505.1234")]));
        add(on(lw(&[[40.0, -0.1], [45.0, -0.1], [45.0, 0.1], [40.0, 0.1]], true, 0.0), &nl("VW", "MARKERING", Element::G, Status::B), &[("bron", "BGT")]));
        let dtm = nl("OG", "DTM", Element::G, Status::B);
        add(on(mesh(&[[0.0, 0.0, 1.0], [10.0, 0.0, 1.0], [10.0, 10.0, 1.1]], &[&[0, 1, 2]], Some((90, 120, 60))), &dtm, &[("bron", "AHN + luchtfoto PDOK")]));
        add(on(mesh(&[[0.0, 0.0, 1.0], [10.0, 10.0, 1.1], [0.0, 10.0, 1.0]], &[&[0, 1, 2]], Some((120, 120, 120))), &dtm, &[("bron", "AHN + luchtfoto PDOK")]));
        add(on(lw(&[[0.0, 60.0], [50.0, 70.0]], false, 0.0), "GIS-OSM-WEGEN", &[("highway", "residential")]));
        add(on(EntityType::RasterImage(RasterImage::with_size("luchtfoto.png", Vector3::new(0.0, 0.0, 0.0), 100.0, 100.0, 100.0, 100.0).into()), "GIS-LUCHTFOTO", &[]));
        add(on(line3(&[[0.0, 12.0, 10.0], [100.0, 12.0, 11.9]]), &nl("GW", "TALUD_TEEN", Element::G, Status::N), &[("corridor", "Corridor A1"), ("as", "A1")]));
        add(on(mesh(&[[0.0, -4.0, 1.0], [100.0, -4.0, 1.0], [100.0, -8.0, 0.5]], &[&[0, 1, 2]], None), &nl("GW", "ONTGRAVINGSVAK-WERK", Element::G, Status::N), &[]));
        doc
    }

    pub fn sample_site() -> Site {
        Site {
            label: "Grote Kerk Dordrecht".into(),
            lon: 4.6612,
            lat: 51.8126,
            crs: "EPSG:28992".into(),
            crs_name: "Amersfoort / RD New".into(),
            origin_e: 105000.0,
            origin_n: 425000.0,
            absolute: false,
            ..Site::default()
        }
    }

    fn export_sample() -> (String, Report) {
        export_drawing("voorbeeld.dwg", Uuid::default())
    }

    fn export_drawing(name: &str, drawing: Uuid) -> (String, Report) {
        let doc = sample();
        let site = sample_site();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: name.into(), drawing: Some(drawing) };
        let mut report = Report::default();
        let out = export(&src, &Options::default(), Vec::new(), &mut report).unwrap();
        (String::from_utf8(out).unwrap(), report)
    }

    #[test]
    fn corridor_parts_and_layers() {
        let mut doc = CadDocument::new();
        let mut add = |e: EntityType| {
            doc.add_entity(e).unwrap();
        };
        let road = [("corridor", "Corridor A1"), ("as", "A1")];
        let with = |extra: &[(&'static str, &'static str)]| -> Vec<(&'static str, &'static str)> { road.iter().chain(extra).copied().collect() };
        let block = |x: f64, z: f64| mesh(&[[x, 0.0, z], [x + 10.0, 0.0, z], [x + 10.0, 3.0, z], [x, 3.0, z - 0.1]], &[&[0, 1, 2], &[0, 2, 3]], None);
        add(on(block(0.0, 1.0), &nl("VH", "GESLOTENVERHARDING_ASFALT_DEKLAAG", Element::G, Status::N), &with(&[("laag", "AC 11 surf (deklaag)"), ("rol", "verharding")])));
        add(on(block(0.0, 0.7), &nl("VH", "FUNDERING_GRANULAAT", Element::G, Status::N), &with(&[("laag", "menggranulaat (fundering)"), ("rol", "fundering")])));
        add(on(block(20.0, 1.1), &nl("VH", "KANTOPSLUITING_TROTTOIRBAND", Element::G, Status::N), &with(&[("band", "trottoirband 13/15x25")])));
        add(on(block(40.0, 0.2), &nl("GW", "WATERGANG_SLOOT", Element::G, Status::N), &with(&[("onderdeel", "sloot")])));
        add(on(block(60.0, 0.3), &nl("GW", "CUNET_BODEM", Element::G, Status::N), &with(&[("oppervlak", "onderkant verhardingsconstructie (subgrade)")])));
        add(on(line3(&[[0.0, 5.0, 1.0], [100.0, 5.0, 1.0]]), &nl("GW", "WATERGANG_SLOOT_BODEM", Element::G, Status::N), &with(&[])));
        add(on(block(80.0, 1.0), &nl("OG", "TRIANGULATIE", Element::G, Status::N), &[("kruispunt", "Kruispunt A1 / B1")]));
        add(on(lw(&[[500.0, 0.0], [510.0, 0.0]], false, 0.0), &nl("VH", "GESLOTENVERHARDING_ASFALT_DEKLAAG", Element::G, Status::N), &[("profieltype", "stadsstraat")]));
        let src = Source { doc: &doc, f: 1.0, site: None, name: "corridor.dwg".into(), drawing: Default::default() };
        let mut r = Report::default();
        let out = String::from_utf8(export(&src, &Options::default(), Vec::new(), &mut r).unwrap()).unwrap();
        let n = |k: &str| r.classes.get(k).copied().unwrap_or(0);
        assert_eq!(n("IfcCourse"), 2, "{:?}", r.classes);
        assert_eq!(n("IfcKerb"), 1);
        assert_eq!(n("IfcGeographicElement"), 4, "ditch body and bottom line, subgrade, junction surface: {:?}", r.classes);
        assert_eq!(n("IfcRoad"), 2, "the corridor and the junction");
        assert_eq!(r.skipped.get("profieltype"), Some(&1), "{:?}", r.skipped);
        assert!(out.contains(".PAVEMENT.") && out.contains("'menggranulaat (fundering)'"), "courses: surfacing and a named foundation");
        let tr = crate::lang::tr;
        let says = |entity: &str, words: &str| out.lines().any(|l| l.contains(&format!("={entity}(")) && l.contains(&format!("'{words}'")));
        assert!(says("IFCPROPERTYSINGLEVALUE", tr("onderkant verhardingsconstructie (subgrade)", "underside of the pavement (subgrade)")));
        assert!(says("IFCROAD", tr("Kruispunt A1 / B1", "Junction A1 / B1")) && says("IFCPROPERTYSINGLEVALUE", tr("Kruispunt A1 / B1", "Junction A1 / B1")));
    }

    #[test]
    fn a_designed_sewer_becomes_pipes_and_manholes() {
        let mut doc = CadDocument::new();
        let pipe = nl("RI", "DWA_RIOOLLEIDING_PVC_250", Element::G, Status::N);
        let put = nl("RI", "DWA_RIOOLPUT_INSPECTIEPUT", Element::G, Status::N);
        doc.add_entity(on(
            lw(&[[0.0, 0.0], [40.0, 0.0]], false, 0.0),
            &pipe,
            &[("riool", "DWA1"), ("rol", "leiding"), ("leiding", "P101-P102"), ("van", "P101"), ("naar", "P102"), ("diameter", "250"), ("binnendiameter", "235.4"), ("wanddikte", "7.3"), ("materiaal", "PVC"), ("bob_van", "1.2000"), ("bob_naar", "1.0400"), ("verhang", "0.004000")],
        ))
        .unwrap();
        for (x, name, low) in [(0.0, "P101", "1.200"), (40.0, "P102", "1.040")] {
            let c = EntityType::Circle(ocs_plugin_api::host::codec::Circle::from_center_radius(Vector3::new(x, 0.0, 0.0), 0.4));
            doc.add_entity(on(c, &put, &[("riool", "DWA1"), ("rol", "put"), ("put", name), ("maaiveld", "2.900"), ("bob_laagst", low), ("afmeting", "800")])).unwrap();
        }
        doc.add_entity(on(lw(&[[19.0, 0.5], [20.0, 0.0], [19.0, -0.5]], false, 0.0), &nl("RI", "DWA_STROMINGSRICHTING", Element::G, Status::N), &[("riool", "DWA1"), ("rol", "label")])).unwrap();
        let site = sample_site();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "riool.dwg".into(), drawing: Default::default() };
        let mut r = Report::default();
        let ifc = String::from_utf8(export(&src, &Options::default(), Vec::new(), &mut r).unwrap()).unwrap();
        assert_eq!(r.classes.get("IfcPipeSegment"), Some(&1), "{:?}", r.classes);
        assert_eq!(r.classes.get("IfcDistributionChamberElement"), Some(&2), "{:?}", r.classes);
        assert_eq!(r.classes.get("IfcAnnotation"), Some(&1), "the flow arrow: {:?}", r.classes);
        assert!(ifc.contains("IFCSWEPTDISKSOLID") && ifc.contains("IFCEXTRUDEDAREASOLID"), "3D bodies");
        assert!(ifc.contains("'OpenInfra_Sewer'") && ifc.contains("'InvertLevelStart'") && ifc.contains("'GroundLevel'"));
        assert!(ifc.contains("'P101-P102'") && ifc.contains("'P101'"), "names");
        assert!(ifc.contains(&format!("{})", coord(1.2 + 0.1177))), "axis height");
    }

    #[test]
    fn every_part_gets_its_ifc_class() {
        let (ifc, r) = export_sample();
        let n = |k: &str| r.classes.get(k).copied().unwrap_or(0);
        assert_eq!(n("IfcAlignment"), 2, "road and rail: {:?}", r.classes);
        assert_eq!(n("IfcBuilding"), 1, "two meshes of one BAG building");
        assert_eq!(n("IfcBorehole"), 1);
        assert_eq!(n("IfcGeotechnicalStratum"), 2);
        assert_eq!(n("IfcGeographicElement"), 2, "TIN and photo terrain");
        assert_eq!(n("IfcCableSegment"), 1);
        assert_eq!(n("IfcPipeSegment"), 1);
        assert_eq!(n("IfcPavement"), 1);
        assert_eq!(n("IfcEarthworksCut"), 1);
        assert_eq!(n("IfcRoad"), 1);
        assert_eq!(n("IfcSurfaceFeature"), 1, "the marking on the asphalt");
        assert!(ifc.contains("IFCRELADHERESTOELEMENT("));
        assert!(ifc.contains("IFCRELVOIDSELEMENT("), "the excavation cuts the ground");
        assert!(n("IfcAnnotation") >= 4, "{:?}", r.classes);
        assert_eq!(r.skipped.get("kaartbeeld (raster)"), Some(&1));
        assert_eq!(r.skipped.get("profiel- en dwarsprofielweergave"), Some(&4), "{:?}", r.skipped);
        assert_eq!(r.crs.as_deref(), Some("EPSG:28992"));
        for needle in [
            "FILE_SCHEMA(('IFC4X3_ADD2'));",
            "IFCMAPCONVERSION(",
            "IFCPROJECTEDCRS('EPSG:28992'",
            ".PARABOLICARC.",
            ".CIRCULARARC.",
            ".CLOTHOID.",
            "IFCCLOTHOID(",
            "IFCALIGNMENTCANT(",
            ".LINEARTRANSITION.",
            "IFCGRADIENTCURVE(",
            "IFCINDEXEDCOLOURMAP(",
            "IFCPAVEMENT(",
            ".FLEXIBLE.",
            "'Pset_Stationing'",
            "'OpenInfra_NLCS'",
            "IFCLABEL('NL.IMBAG.Pand.0505100000012345')",
            "Grote Kerk \\X2\\2014\\X0\\ Dordrecht",
        ] {
            assert!(ifc.contains(needle), "missing {needle}");
        }
        assert!(ifc.contains(",105000.,425000.,0.,1.,0.,$);"));
    }

    #[test]
    fn survey_symbols_parcels_and_water_analyses() {
        use ocs_plugin_api::host::codec::entities::Insert;
        let mut doc = CadDocument::new();
        let tree = on(EntityType::Insert(Insert::new("OI_SYMBOOL_BOOM", Vector3::new(10.0, 5.0, 1.5)).into()), &nl("GR", "BOOM", Element::S, Status::B), &[("code", "SBM"), ("soort", "Eik")]);
        let gully = on(EntityType::Insert(Insert::new("OI_SYMBOOL_KOLK", Vector3::new(12.0, 5.0, 1.5)).into()), &nl("RI", "GWA_KOLK", Element::S, Status::B), &[("code", "SSK")]);
        let hydrant = on(EntityType::Insert(Insert::new("OI_SYMBOOL_BRANDKRAAN", Vector3::new(14.0, 5.0, 1.5)).into()), &nl("KL", "WATER_BRANDLEIDING_BRANDHYDRANT", Element::S, Status::B), &[("code", "SBKR")]);
        let vehicle = on(EntityType::Insert(Insert::new("OI_CAR_TOP", Vector3::new(0.0, 0.0, 0.0)).into()), "OI-VOERTUIGEN", &[("vehicle", "car")]);
        let parcel = on(lw(&[[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]], true, 0.0), &nl("KG", "GRENS_PERCEEL", Element::G, Status::N), &[("perceel", "P1"), ("oppervlakte_m2", "400.00")]);
        let catchment = on(lw(&[[0.0, 0.0], [30.0, 0.0], [30.0, 30.0]], true, 0.0), "OI-STROOMGEBIED", &[("stroomgebied", "SG1"), ("oppervlakte_m2", "450.0")]);
        let pond = on(lw(&[[1.0, 1.0], [3.0, 1.0], [3.0, 3.0]], true, 0.0), "OI-PLAS", &[("plas", "1"), ("volume_m3", "0.40")]);
        let drop = on(line3(&[[0.0, 0.0, 2.0], [5.0, 0.0, 1.5]]), "OI-WATERDRUPPEL", &[("waterdruppel", "1")]);
        for e in [tree, gully, hydrant, vehicle, parcel, catchment, pond, drop] {
            doc.add_entity(e).unwrap();
        }
        let src = Source { doc: &doc, f: 1.0, site: None, name: "overig.dwg".into(), drawing: Default::default() };
        let mut r = Report::default();
        let out = String::from_utf8(export(&src, &Options::default(), Vec::new(), &mut r).unwrap()).unwrap();
        let n = |k: &str| r.classes.get(k).copied().unwrap_or(0);
        assert_eq!(n("IfcGeographicElement"), 1, "the tree: {:?}", r.classes);
        assert_eq!(n("IfcDistributionChamberElement"), 1, "the gully");
        assert_eq!(n("IfcFireSuppressionTerminal"), 1, "the hydrant");
        assert_eq!(n("IfcAnnotation"), 4, "parcel, catchment, pond and drop: {:?}", r.classes);
        assert_eq!(r.skipped.get("blokverwijzing"), Some(&1), "the vehicle stays out");
        for needle in [".VEGETATION.", ".SUMP.", ".FIREHYDRANT.", "'Stroomgebied'", "'Plas'", "'Waterdruppel'", "IFCLABEL('P1')", "IFCLABEL('SG1')"] {
            assert!(out.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn the_same_drawing_gives_the_same_ids() {
        let ids = |s: &str, classes: &[&str]| {
            s.lines()
                .filter(|l| classes.is_empty() || classes.iter().any(|c| l.contains(&format!("={c}("))))
                .filter_map(|l| l.split_once("=IFC")?.1.split_once("('")?.1.split_once('\'').map(|(g, _)| g.to_string()))
                .filter(|g| g.len() == 22)
                .collect::<Vec<_>>()
        };
        let drawing = Uuid::from_u128(0x7c0e_1a4e_0000_4000_8000_0000_0000_0001);
        let (a, _) = export_drawing("voorbeeld.dwg", drawing);
        let (b, _) = export_drawing("revisie 2.dwg", drawing);
        assert_eq!(ids(&a, &[]), ids(&b, &[]));
        let objects = ["IFCPROJECT", "IFCSITE", "IFCBUILDING", "IFCALIGNMENT"];
        assert_eq!(ids(&a, &objects).len(), 5);
        let (c, _) = export_drawing("voorbeeld.dwg", Uuid::from_u128(0x7c0e_1a4e_0000_4000_8000_0000_0000_0002));
        let other: HashSet<String> = ids(&c, &objects).into_iter().collect();
        assert!(ids(&a, &objects).iter().all(|g| !other.contains(g)));
        let doc = sample();
        let site = sample_site();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "voorbeeld.dwg".into(), drawing: Some(drawing) };
        let aggregates = ["IFCROAD", "IFCBOREHOLE"];
        for (field, value) in [("corridor", "Corridor A1"), ("grondsoort", "klei")] {
            let last = doc.model_space_entities().filter(|e| crate::object_data::value(e, field).as_deref() == Some(value)).map(|e| e.common().handle).max().unwrap();
            let mut report = Report::default();
            let only = Options { only: Some(HashSet::from([last])), ..Options::default() };
            let part = String::from_utf8(export(&src, &only, Vec::new(), &mut report).unwrap()).unwrap();
            let found = ids(&part, &aggregates);
            assert!(!found.is_empty() && found.iter().all(|g| ids(&a, &aggregates).contains(g)), "{field}: {found:?} {:?}", ids(&a, &aggregates));
        }

        let mut doc = CadDocument::new();
        let bro = [("bron", "BRO CPT"), ("bro_id", "CPT000000012345")];
        let text = Text::with_value("CPT000000012345".to_string(), Vector3::new(50.0, 52.0, 0.0)).with_height(1.0);
        let label = doc.add_entity(on(EntityType::Text(text.into()), &nl("MO", "ONDERZOEK_SONDERING", Element::T, Status::B), &bro)).unwrap();
        for (top, bottom, soil) in [(1.2, -3.0, "zand"), (-3.0, -8.5, "klei")] {
            let stratum = mesh(&[[50.0, 50.0, top], [50.5, 50.0, top], [50.5, 50.0, bottom], [50.0, 50.0, bottom]], &[&[0, 1, 2, 3]], None);
            let data: Vec<(&str, &str)> = bro.iter().copied().chain([("grondsoort", soil)]).collect();
            doc.add_entity(on(stratum, &nl("MO", "ONDERZOEK_SONDERING", Element::G, Status::B), &data)).unwrap();
        }
        let borehole = |doc: &CadDocument| {
            let src = Source { doc, f: 1.0, site: None, name: "boring.dwg".into(), drawing: Some(drawing) };
            let out = export(&src, &Options { no_texts: true, ..Options::default() }, Vec::new(), &mut Report::default()).unwrap();
            ids(&String::from_utf8(out).unwrap(), &["IFCBOREHOLE"])
        };
        let with_label = borehole(&doc);
        doc.remove_entity(label);
        assert_eq!(with_label.len(), 1);
        assert_eq!(with_label, borehole(&doc), "the borehole's GlobalId follows its view graphics");

        let mut doc = corridor_sample();
        let Some(EntityType::Mesh(design)) = doc.model_space_entities().find(|e| matches!(e, EntityType::Mesh(_)) && crate::object_data::value(e, "corridor").is_some()).cloned() else { panic!("no design surface") };
        let lower: Vec<[f64; 3]> = design.vertices.iter().map(|v| [v.x, v.y, v.z - 0.25]).collect();
        let faces: Vec<Vec<usize>> = design.faces.iter().map(|f| f.vertices.clone()).collect();
        let faces: Vec<&[usize]> = faces.iter().map(|f| f.as_slice()).collect();
        let subgrade = [("corridor", "Corridor A2"), ("as", "A2"), ("oppervlak", "onderkant verhardingsconstructie (subgrade)")];
        doc.add_entity(on(mesh(&lower, &faces, None), &nl("GW", "CUNET_BODEM", Element::G, Status::N), &subgrade)).unwrap();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "corridor.dwg".into(), drawing: Some(drawing) };
        let courses = |only: Option<Handle>| {
            let opt = Options { only: only.map(|h| HashSet::from([h])), ..Options::default() };
            let ifc = String::from_utf8(export(&src, &opt, Vec::new(), &mut Report::default()).unwrap()).unwrap();
            let lines: Vec<&str> = ifc.lines().filter(|l| l.contains("=IFCCOURSE(")).collect();
            let member = |r: &str, id: &str| [format!("({id},"), format!(",{id},"), format!(",{id})"), format!("({id})")].iter().any(|m| r.contains(m.as_str()));
            for l in &lines {
                let course = l.split('=').next().unwrap();
                let id = ifc.lines().find(|r| r.contains("=IFCRELAGGREGATES(") && member(r, course)).map(|r| r.split("$,$,$,").nth(1).unwrap().split(',').next().unwrap().to_string()).unwrap_or(course.to_string());
                assert!(ifc.lines().any(|r| r.contains("=IFCRELCONTAINEDINSPATIALSTRUCTURE(") && member(r, &id)), "{l} is in no road part");
            }
            ids(&lines.join("\n"), &["IFCCOURSE"])
        };
        let whole = courses(None);
        let surfaces: Vec<Handle> = doc.model_space_entities().filter(|e| matches!(e, EntityType::Mesh(_)) && crate::object_data::value(e, "corridor").is_some()).map(|e| e.common().handle).collect();
        let alone: Vec<Vec<String>> = surfaces.iter().map(|h| courses(Some(*h))).collect();
        let mut doc = corridor_sample();
        let ground = doc.model_space_entities().find(|e| crate::object_data::value(e, "terrein").is_some()).map(|e| e.common().handle).unwrap();
        doc.remove_entity(ground);
        let mut halves = Vec::new();
        for (name, y0, y1) in [("Terrein 1", -20.0, 0.0), ("Terrein 2", 0.0, 20.0)] {
            let half = mesh(&[[-10.0, y0, 1.0], [110.0, y0, 1.0], [110.0, y1, 1.0], [-10.0, y1, 1.0]], &[&[0, 1, 2], &[0, 2, 3]], None);
            halves.push(doc.add_entity(on(half, &nl("OG", "TRIANGULATIE", Element::G, Status::B), &[("terrein", name), ("bron", "AHN")])).unwrap());
        }
        let design = doc.model_space_entities().find(|e| matches!(e, EntityType::Mesh(_)) && crate::object_data::value(e, "corridor").is_some()).map(|e| e.common().handle).unwrap();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "corridor.dwg".into(), drawing: Some(drawing) };
        let fills = |only: Option<HashSet<Handle>>| {
            let ifc = String::from_utf8(export(&src, &Options { only, ..Options::default() }, Vec::new(), &mut Report::default()).unwrap()).unwrap();
            ids(&ifc, &["IFCEARTHWORKSFILL"])
        };
        let both = fills(None);
        let one = fills(Some(HashSet::from([design, halves[0]])));
        assert_eq!(both.len(), 2, "a fill on each half: {both:?}");
        assert!(one.len() == 1 && both.contains(&one[0]), "{one:?} {both:?}");
        assert_eq!(surfaces.len(), 2);
        assert!(alone.iter().all(|c| !c.is_empty()), "each surface gives courses: {alone:?}");
        let (mut a, mut b) = (whole.clone(), alone.concat());
        a.sort();
        b.sort();
        assert_eq!(a, b, "each surface alone: {alone:?}");
    }

    fn check_excavation_without_exported_ground(terrain: EntityType, name: &str) {
        let mut doc = CadDocument::new();
        doc.add_entity(on(terrain, &nl("OG", "TRIANGULATIE", Element::G, Status::B), &[])).unwrap();
        doc.add_entity(on(
            lw(&[[0.0, 10.0], [5.0, 10.0], [5.0, 15.0], [0.0, 15.0]], true, 0.0),
            &nl("GW", "ONTGRAVINGSVAK-WERK", Element::G, Status::N), &[("controle_id", "ontgraving-behoud-017")],
        )).unwrap();
        let src = Source { doc: &doc, f: 1.0, site: None, name: format!("{name}.dwg"), drawing: Default::default() };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ifc-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.ifc"));
        let report = write(&src, &Options::default(), &path).unwrap();
        let data = std::fs::read_to_string(&path).unwrap();
        assert_eq!(report.classes.get("IfcEarthworksCut"), None, "an opening requires an exported ground host");
        assert_eq!(report.classes.get("IfcGeographicElement"), Some(&1), "preserve the excavation geometry as a geographic element");
        assert!(data.contains("IFCRELCONTAINEDINSPATIALSTRUCTURE("));
        assert!(!data.contains("IFCRELVOIDSELEMENT("));
    }

    #[test]
    fn excavation_with_collapsed_terrain_stays_geographic() {
        let terrain = mesh(&[[0.0, 0.0, 0.0], [0.0001, 0.0, 0.0], [0.0, 0.0001, 0.0]], &[&[0, 1, 2]], None);
        check_excavation_without_exported_ground(terrain, "ontgraving-ingeklapt-terrein");
    }

    #[test]
    fn excavation_with_only_a_terrain_outline_stays_geographic() {
        let terrain = lw(&[[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]], true, 0.0);
        check_excavation_without_exported_ground(terrain, "ontgraving-terreinomtrek");
    }

    #[test]
    fn values_and_angles() {
        assert_eq!(value("1470"), "IFCREAL(1470.)");
        assert_eq!(value("1,25"), "IFCREAL(1.25)");
        assert_eq!(value("0505100000012345"), "IFCLABEL('0505100000012345')");
        assert_eq!(value("zand"), "IFCLABEL('zand')");
        assert_eq!(compound(51.5), "(51,30,0,0)");
        assert_eq!(compound(-4.25), "(-4,-15,0,0)");
        assert_eq!(plain("{\\fArial|b1;Grote}\\PKerk"), "Grote Kerk");
    }

    #[test]
    fn sheets_stay_out_and_labels_follow_the_text_switch() {
        let mut doc = CadDocument::new();
        let sheet = [("bladen", "A1 A1")];
        let label = [("label", "stationering"), ("bron", "1A"), ("vingerafdruk", "0123456789abcdef")];
        let frame = lw(&[[0.0, 0.0], [600.0, 0.0], [600.0, 300.0], [0.0, 300.0]], true, 0.0);
        doc.add_entity(on(frame, &nl("AL", "TEKENBLADGRENS", Element::G, Status::N), &sheet)).unwrap();
        doc.add_entity(on(EntityType::Text(Text::with_value("BLAD 1 VAN 2".to_string(), Vector3::new(5.0, 290.0, 0.0)).into()), &nl("AL", "TEKENBLADGRENS", Element::T, Status::N), &sheet)).unwrap();
        doc.add_entity(on(EntityType::Text(Text::with_value("AANSLUITLIJN 0+500".to_string(), Vector3::new(500.0, 50.0, 0.0)).into()), &nl("AL", "BLADVERWIJZING_AS", Element::T, Status::N), &sheet)).unwrap();
        doc.add_entity(on(lw(&[[100.0, -2.5], [100.0, 2.5]], false, 0.0), &nl("AM", "KILOMETRERING", Element::G, Status::N), &label)).unwrap();
        doc.add_entity(on(EntityType::Text(Text::with_value("0+100".to_string(), Vector3::new(100.0, 4.0, 0.0)).into()), &nl("AM", "KILOMETRERING", Element::T, Status::N), &label)).unwrap();
        let site = sample_site();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "bladen.dwg".into(), drawing: Default::default() };
        let run = |opt: &Options| {
            let mut r = Report::default();
            export(&src, opt, Vec::new(), &mut r).unwrap();
            r
        };
        let r = run(&Options::default());
        assert_eq!(r.skipped.get("tekenblad en profielkader"), Some(&3), "{:?}", r.skipped);
        assert_eq!(r.classes.get("IfcAnnotation"), Some(&2), "{:?}", r.classes);
        let r = run(&Options { no_texts: true, ..Options::default() });
        assert_eq!(r.skipped.get("tekst"), Some(&4), "{:?}", r.skipped);
        assert_eq!(r.skipped.get("tekenblad en profielkader"), Some(&1), "{:?}", r.skipped);
        assert_eq!(r.classes.get("IfcAnnotation"), None, "{:?}", r.classes);
    }

    pub fn corridor_sample() -> CadDocument {
        let mut doc = CadDocument::new();
        let mut add = |e: EntityType| {
            doc.add_entity(e).unwrap();
        };
        let al = Alignment::from_pis(&[[0.0, 0.0], [100.0, 0.0]], &[]).unwrap();
        add(on(EntityType::LwPolyline(al.to_polyline()), &nl("AM", "AS", Element::G, Status::N), &[("as", "A2"), ("beginstation", "0.000")]));
        add(on(mesh(&[[-10.0, -20.0, 1.0], [110.0, -20.0, 1.0], [110.0, 20.0, 1.0], [-10.0, 20.0, 1.0]], &[&[0, 1, 2], &[0, 2, 3]], None), &nl("OG", "TRIANGULATIE", Element::G, Status::B), &[("terrein", "Terrein 1"), ("bron", "AHN")]));
        let profile = [(-8.0, 1.0), (-4.75, 1.86), (-3.25, 1.92), (0.0, 2.0), (3.25, 1.92), (4.75, 1.86), (8.0, 1.0)];
        let mut verts = Vec::new();
        for x in [0.0, 50.0, 100.0] {
            for (o, z) in profile {
                verts.push([x, -o, z]);
            }
        }
        let n = profile.len();
        let mut faces: Vec<Vec<usize>> = Vec::new();
        for s in 0..2 {
            for j in 0..n - 1 {
                let (a, b) = (s * n + j, (s + 1) * n + j);
                faces.push(vec![a, a + 1, b + 1]);
                faces.push(vec![a, b + 1, b]);
            }
        }
        let faces: Vec<&[usize]> = faces.iter().map(|f| f.as_slice()).collect();
        let data = [("corridor", "Corridor A2"), ("as", "A2"), ("sjabloon", "weg")];
        add(on(mesh(&verts, &faces, None), &nl("OG", "TRIANGULATIE", Element::G, Status::N), &data));
        for (j, (o, z)) in profile.iter().enumerate() {
            let (group, object) = match j {
                0 | 6 => ("GW", "TALUD_TEEN"),
                1 | 5 => ("GR", "GRAS_BERM"),
                2 | 4 => ("VH", "GESLOTENVERHARDING_ASFALT"),
                _ => ("AM", "AS"),
            };
            let line = line3(&[[0.0, -o, *z], [50.0, -o, *z], [100.0, -o, *z]]);
            add(on(line, &nl(group, object, Element::G, Status::N), if j == 3 { &data[..] } else { &[] }));
        }
        doc
    }

    #[test]
    fn a_corridor_becomes_road_parts_and_earthworks() {
        let doc = corridor_sample();
        let site = sample_site();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ifc-test");
        std::fs::create_dir_all(&dir).unwrap();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "corridor.dwg".into(), drawing: Default::default() };
        let r = write(&src, &Options::default(), &dir.join("corridor.ifc")).unwrap();
        let n = |k: &str| r.classes.get(k).copied().unwrap_or(0);
        assert_eq!(n("IfcRoad"), 1, "{:?}", r.classes);
        assert_eq!(n("IfcRoadPart"), 3, "carriageway, shoulder, slope");
        assert_eq!(n("IfcCourse"), 3);
        assert_eq!(n("IfcEarthworksFill"), 1);
        assert_eq!(n("IfcEarthworksCut"), 0, "the road lies above the ground everywhere");
        let ifc = std::fs::read_to_string(dir.join("corridor.ifc")).unwrap();
        assert_eq!(ifc.matches(".TERRAIN.").count(), 1, "only the existing ground; the design surface became the road");
        let road_rel = ifc.lines().find(|l| l.contains("=IFCRELCONTAINEDINSPATIALSTRUCTURE(") && l.contains(&format!(",{});", ifc.lines().find(|l| l.contains("=IFCROAD(")).unwrap().split('=').next().unwrap()))).unwrap();
        assert!(road_rel.matches('#').count() >= 7, "fill and six edge lines in the road: {road_rel}");
        for needle in [".CARRIAGEWAY.", ".SOFTSHOULDER.", ".ROADSIDE.", ".PAVEMENT.", ".EMBANKMENT.", "IFCRELPOSITIONS(", "'OpenInfra_Earthworks'"] {
            assert!(ifc.contains(needle), "missing {needle}");
        }
        let half = (1.0 + 0.92) / 2.0 * 3.25 + (0.92 + 0.86) / 2.0 * 1.5 + 0.86 / 2.0 * 3.25;
        let volume: f64 = ifc
            .lines()
            .find(|l| l.contains("'Volume'"))
            .and_then(|l| l.split("IFCREAL(").nth(1))
            .and_then(|v| v.split(')').next())
            .and_then(|v| v.parse().ok())
            .unwrap();
        assert!((volume - 2.0 * half * 100.0).abs() < 0.01, "{volume} vs {}", 2.0 * half * 100.0);
        assert!(ifc.contains("IFCREAL(1.)") || ifc.contains("IFCLABEL('true')"), "closed");
    }

    #[test]
    fn writes_the_sample_for_the_validator() {
        let doc = sample();
        let site = sample_site();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ifc-test");
        std::fs::create_dir_all(&dir).unwrap();
        let src = Source { doc: &doc, f: 1.0, site: Some(&site), name: "voorbeeld.dwg".into(), drawing: Default::default() };
        let r = write(&src, &Options::default(), &dir.join("voorbeeld.ifc")).unwrap();
        assert!(r.instances > 100);
    }
}
