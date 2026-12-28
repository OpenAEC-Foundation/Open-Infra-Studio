use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use ocs_plugin_api::host::codec::{entities::TextHorizontalAlignment, CadDocument, EntityType, Handle, Line, Point};

use super::heights::{HeightReference, HeightReferences};
use super::{data_value, record, v3, Ctx, Maaiveld, Out};
use crate::gis::crs::{self, HeightUnit, XY};
use crate::hoogte::nap;
use crate::lang::{tr, tr_format};
use crate::nlcs::Element;
use crate::object_data::DrawingPoint;

#[derive(Clone, Debug, PartialEq)]
pub struct SurveyPoint {
    pub name: String,
    pub e: f64,
    pub n: f64,
    pub z: Option<f64>,
    pub code: String,
}

mod earlier;
use earlier::EarlierPoint;

impl SurveyPoint {
    fn from_drawing(p: DrawingPoint<'_>, ctx: &Ctx, fallback: impl FnOnce() -> String) -> Self {
        let [e, n] = ctx.from_drawing(p.xy);
        Self { name: p.number.map_or_else(fallback, str::to_owned), e, n, z: p.height_m(ctx.f), code: p.code.unwrap_or_default().into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Auto,
    Pnezd,
    Penzd,
    Nezd,
    Enzd,
}

impl Format {
    pub const ALL: [Format; 5] = [Format::Auto, Format::Penzd, Format::Pnezd, Format::Enzd, Format::Nezd];

    pub fn label(self) -> &'static str {
        match self {
            Format::Auto => crate::lang::tr("Automatisch", "Automatic"),
            Format::Pnezd => crate::lang::tr("PNEZD (punt, noord, oost, Z, code)", "PNEZD (point, northing, easting, Z, code)"),
            Format::Penzd => crate::lang::tr("PENZD (punt, X, Y, Z, code)", "PENZD (point, X, Y, Z, code)"),
            Format::Nezd => crate::lang::tr("NEZD (noord, oost, Z, code)", "NEZD (northing, easting, Z, code)"),
            Format::Enzd => "ENZD (X, Y, Z, code)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Format::Auto => "auto",
            Format::Pnezd => "PNEZD",
            Format::Penzd => "PENZD",
            Format::Nezd => "NEZD",
            Format::Enzd => "ENZD",
        }
    }

    fn named(self) -> bool {
        matches!(self, Format::Pnezd | Format::Penzd)
    }

    fn north_first(self) -> bool {
        matches!(self, Format::Pnezd | Format::Nezd)
    }

    fn from_header(line: &str) -> Option<Self> {
        let names = fields(line);
        let axis = |i: usize| match names.get(i).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("x" | "e" | "east" | "easting" | "oost") => 'x',
            Some("y" | "n" | "north" | "northing" | "noord") => 'y',
            _ => '-',
        };
        match (axis(0), axis(1), axis(2)) {
            ('y', 'x', 'y') if names[0].eq_ignore_ascii_case("n") => Some(Self::Penzd),
            ('x', 'y', _) => Some(Self::Enzd),
            ('y', 'x', _) => Some(Self::Nezd),
            (_, 'x', 'y') => Some(Self::Penzd),
            (_, 'y', 'x') => Some(Self::Pnezd),
            _ => None,
        }
    }
}

fn num(t: &str) -> Option<f64> {
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    t.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

fn fields(l: &str) -> Vec<String> {
    let parts: Vec<&str> = if l.contains(';') {
        l.split(';').collect()
    } else if l.contains('\t') {
        l.split('\t').collect()
    } else if l.contains(',') {
        l.split(',').collect()
    } else {
        l.split_whitespace().collect()
    };
    parts.into_iter().map(|t| t.trim().trim_matches('"').to_string()).collect()
}

fn read_line(f: &[String], named: bool) -> Option<(Option<String>, f64, f64, Option<f64>, String)> {
    let rest = |from: usize| f.get(from..).map(|r| r.join(" ").trim().to_string()).unwrap_or_default();
    if named {
        let (a, b) = (num(f.get(1)?)?, num(f.get(2)?)?);
        let z = f.get(3).and_then(|t| num(t));
        let code = if z.is_some() { rest(4) } else { rest(3) };
        Some((Some(f.first()?.clone()), a, b, z, code))
    } else {
        let (a, b) = (num(f.first()?)?, num(f.get(1)?)?);
        let z = f.get(2).and_then(|t| num(t));
        let code = if z.is_some() { rest(3) } else { rest(2) };
        Some((None, a, b, z, code))
    }
}

pub struct Parsed {
    pub points: Vec<SurveyPoint>,
    pub format: Format,
    pub skipped: usize,
    pub every_line_read: bool,
}

pub fn parse(text: &str, format: Format) -> Result<Parsed, String> {
    let mut rows = Vec::new();
    let mut skipped = 0;
    let lines = text.trim_start_matches('\u{feff}').lines().filter(|line| {
        let l = line.trim_start();
        !l.is_empty() && !l.starts_with('#') && !l.starts_with("//")
    });
    let header = lines.clone().next().and_then(Format::from_header);
    let format = match format {
        Format::Auto => header.unwrap_or(Format::Auto),
        selected => selected,
    };
    let numbered = std::cell::LazyCell::new(|| {
        lines.clone().map(fields).any(|f| {
            f.len() >= 5 && num(&f[1]).is_some() && num(&f[2]).is_some() && (num(&f[0]).is_none() || num(&f[3]).is_some())
        })
    });
    for f in lines.clone().map(fields) {
        let named = match format {
            Format::Auto => {
                let lead = f.iter().take_while(|t| num(t).is_some()).count();
                lead != 3 || (f.len() >= 5 && f[3].is_empty() && (f[4..].iter().any(|s| !s.is_empty()) || *numbered))
            }
            fmt => fmt.named(),
        };
        match read_line(&f, named) {
            Some(r) => rows.push(r),
            None => skipped += 1,
        }
    }
    if rows.is_empty() {
        return Err(tr("geen punten gevonden (verwacht: puntnummer, X, Y, Z, code per regel)", "no points found (expected: point number, X, Y, Z, code per line)").into());
    }
    let named = rows.iter().filter(|r| r.0.is_some()).count() * 2 >= rows.len();
    let north_first = match format {
        Format::Auto => rows.iter().filter(|r| r.1 > r.2).count() * 2 > rows.len(),
        f => f.north_first(),
    };
    let used = match (format, named, north_first) {
        (Format::Auto, true, true) => Format::Pnezd,
        (Format::Auto, true, false) => Format::Penzd,
        (Format::Auto, false, true) => Format::Nezd,
        (Format::Auto, false, false) => Format::Enzd,
        (f, ..) => f,
    };
    let points = rows
        .into_iter()
        .enumerate()
        .map(|(i, (name, a, b, z, code))| {
            let (e, n) = if north_first { (b, a) } else { (a, b) };
            SurveyPoint { name: name.unwrap_or_else(|| (i + 1).to_string()), e, n, z, code }
        })
        .collect();
    Ok(Parsed { points, format: used, skipped, every_line_read: skipped <= usize::from(header.is_some()) })
}

pub fn write(points: &[SurveyPoint], format: Format) -> String {
    let format = if format == Format::Auto { Format::Penzd } else { format };
    let mut out = String::new();
    for p in points {
        let (a, b) = if format.north_first() { (p.n, p.e) } else { (p.e, p.n) };
        let z = p.z.map(|z| format!("{z:.3}")).unwrap_or_default();
        let code = p.code.replace(',', " ");
        if format.named() {
            out.push_str(&format!("{},{a:.3},{b:.3},{z},{code}\n", p.name.replace(',', " ")));
        } else {
            out.push_str(&format!("{a:.3},{b:.3},{z},{code}\n"));
        }
    }
    out
}

const MARKER: &str = "oi.survey.v1.marker";
const CROSS_ARM: f64 = 0.8;
const CODE_TEXT_MM: f64 = 1.8;

pub(crate) fn is_cross(e: &EntityType) -> bool {
    matches!(e, EntityType::Line(_)) && crate::object_data::value(e, MARKER) == Some("cross")
}

pub fn draw(ctx: &Ctx, points: &[SurveyPoint], source: &str, out: &mut Out) -> Result<usize, String> {
    draw_referenced(ctx, points, source, &Default::default(), out)
}

pub(super) fn draw_referenced(
    ctx: &Ctx, points: &[SurveyPoint], source: &str, reference: &super::heights::HeightReference, out: &mut Out,
) -> Result<usize, String> {
    draw_observations(ctx, points.iter().map(|p| (p, &[][..])), source, reference, out)
}

pub(crate) fn survey_record(
    p: &SurveyPoint, source: &str, reference: &super::heights::HeightReference, attributes: &[(String, String)],
) -> ocs_plugin_api::host::ExtendedDataRecord {
    let mut pairs = vec![("puntnummer", p.name.clone()), ("x", format!("{:.3}", p.e)), ("y", format!("{:.3}", p.n))];
    if let Some(h) = p.z {
        pairs.push(("z", format!("{h:.3}")));
    }
    if !p.code.is_empty() {
        pairs.push(("code", p.code.clone()));
    }
    if !source.is_empty() {
        pairs.push(("bron", source.to_string()));
    }
    reference.write(&mut pairs);
    crate::bridge::object_data(pairs.into_iter().chain(attributes.iter().map(|(key, value)| (key.as_str(), value.clone()))))
}

pub(crate) fn draw_observations<'a>(
    ctx: &Ctx, points: impl ExactSizeIterator<Item = (&'a SurveyPoint, &'a [(String, String)])>,
    source: &str, reference: &super::heights::HeightReference, out: &mut Out,
) -> Result<usize, String> {
    let s_spec = ctx.layer("OG", "HOOGTEPUNT", Element::S)?;
    let t_spec = ctx.layer("OG", "HOOGTEPUNT", Element::T)?;
    let (f, k) = (ctx.f, ctx.k);
    let cross = record(&[(MARKER, "cross".into())]);
    let count = points.len();
    for (p, attributes) in points {
        let at = ctx.to_drawing([p.e, p.n]);
        let z = p.z.unwrap_or(0.0) * f;
        if !at.iter().all(|v| v.is_finite()) || !z.is_finite() {
            return Err(format!("{} '{}'", tr("Ongeldige coördinaten voor punt", "Invalid coordinates for point"), p.name));
        }
        let d = survey_record(p, source, reference, attributes);
        let mut symbol = Vec::new();
        let mut pt = EntityType::Point(Point::from_coords(at[0], at[1], z));
        pt.common_mut().extended_data.add_record(d.clone());
        symbol.push(pt);
        let arm = CROSS_ARM * k;
        for (a, b) in [([at[0] - arm, at[1]], [at[0] + arm, at[1]]), ([at[0], at[1] - arm], [at[0], at[1] + arm])] {
            let mut line = Line::from_points(v3(a, z), v3(b, z));
            line.common.extended_data.add_record(cross.clone());
            symbol.push(EntityType::Line(line));
        }
        for e in symbol.iter_mut() {
            let c = e.common_mut();
            c.layer = s_spec.name.clone();
            c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        }
        out.put(&s_spec, symbol);
        if ctx.opt.point_labels {
            let left = |mut t: EntityType| {
                if let EntityType::Text(tx) = &mut t {
                    tx.horizontal_alignment = TextHorizontalAlignment::Left;
                    tx.insertion_point.z = z;
                    if let Some(a) = tx.alignment_point.as_mut() {
                        a.z = z;
                    }
                }
                t
            };
            let mut labels = vec![left(ctx.text([at[0] + 1.2 * k, at[1] + 1.4 * k], &p.name, 1.8, 0.0, &t_spec, None))];
            if let Some(h) = p.z {
                labels.push(left(ctx.text([at[0] + 1.2 * k, at[1] - 1.4 * k], &nap(h, 2), 1.8, 0.0, &t_spec, None)));
            }
            if !p.code.is_empty() {
                labels.push(left(ctx.text([at[0] + 1.2 * k, at[1] - 4.0 * k], &p.code, 1.8, 0.0, &t_spec, None)));
            }
            out.put(&t_spec, labels);
        }
    }
    Ok(count)
}

pub(super) fn from_a_file(name: &str, complete: bool, labels: bool, position: crs::Position) -> crate::bridge::Delivery {
    crate::bridge::Delivery { service: crate::bridge::Service::OneOfFiles(name.to_owned()), complete, labels, ..crate::bridge::Delivery::placed(position) }
}

fn from_codes(e: &EntityType) -> bool {
    data_value(e, "code").is_some() && data_value(e, "x").is_none()
}

pub fn index_points(handles: &[Handle], n: usize) -> Vec<Handle> {
    let points: Vec<Handle> = handles.iter().step_by(3).take(n).copied().collect();
    crate::bridge::index_in_order("punten", &points);
    points
}

pub fn import(path: &std::path::Path, opt: &super::CivielOptions) -> Result<String, String> {
    import_coded(path, opt, None)
}

pub fn import_coded(path: &std::path::Path, opt: &super::CivielOptions, codes: Option<CodeOptions>) -> Result<String, String> {
    import_referenced(path, opt, codes, &Default::default())
}

fn height_unit(ctx: &Ctx) -> HeightUnit {
    ctx.site.as_ref().map_or(HeightUnit::METRE, |site| site.height_unit(None, &site.crs))
}

pub fn import_referenced(
    path: &std::path::Path, opt: &super::CivielOptions, codes: Option<CodeOptions>, reference: &super::heights::HeightReference,
) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut parsed = parse(&text, opt.format)?;
    let height_unit = height_unit(&ctx);
    if parsed.points.iter().any(|p| p.z.is_some()) {
        super::api::note_height_unit(&height_unit);
    }
    parsed.points.iter_mut().filter_map(|p| p.z.as_mut()).for_each(|z| *z *= height_unit.metres);
    let table = match &codes {
        Some(c) => Some(CodeTable::load(c.table.as_deref())?),
        None => None,
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = Out::default();
    let n = draw_referenced(&ctx, &parsed.points, &name, reference, &mut out)?;
    let label = crate::lang::tr_format!("Punten {name}", "Points {name}");
    let (refreshed, coded) = crate::bridge::with_import_undo(&label, || {
        let delivery = crate::bridge::Delivery { apart: from_codes, ..from_a_file(&name, parsed.every_line_read, ctx.opt.point_labels, ctx.position_of_unstated_numbers()) };
        let refreshed = out.refresh(&label, "Landmeten", &delivery)?;
        let points = index_points(&refreshed.placed, n);
        let coded = match &table {
            Some(table) => format!(" {}", apply_codes_from(&ctx, table, &parsed.points, &name, Before::Compared { complete: parsed.every_line_read }, &|_| None, &|i| (reference.clone(), points.get(i).copied()))?),
            None => String::new(),
        };
        Ok((refreshed, coded))
    })?;
    super::api::note("punten", n);
    super::api::note("formaat", parsed.format.short());
    if reference.known() {
        super::api::note("hoogtereferentie", reference.label());
    }
    super::api::note("overgeslagen", parsed.skipped);
    let zs: Vec<f64> = parsed.points.iter().filter_map(|p| p.z).collect();
    let range = if zs.is_empty() {
        String::new()
    } else {
        let (lo, hi) = zs.iter().fold((f64::MAX, f64::MIN), |(a, b), z| (a.min(*z), b.max(*z)));
        tr_format!(", {} tot {} m", ", {} to {} m", nap(lo, 2), nap(hi, 2))
    };
    let written = refreshed.in_drawing();
    Ok(refreshed.tell(tr_format!(
        "{n} punten uit {name} ({}{range}){}{} — {written} elementen{}.",
        "{n} points from {name} ({}{range}){}{} — {written} elements{}.",
        parsed.format.short(),
        if reference.known() { format!(" · {}", reference.label()) } else { String::new() },
        if parsed.skipped > 0 { tr_format!(", {} regels overgeslagen", ", {} lines skipped", parsed.skipped) } else { String::new() },
        if ctx.site.is_none() { tr("; zonder projectlocatie: coördinaten zoals ze zijn", "; without a project location: coordinates as they are") } else { "" }
    )) + &coded)
}

pub fn collect(doc: &CadDocument, ctx: &Ctx, selection: &HashSet<Handle>) -> Vec<SurveyPoint> {
    let mut out = Vec::new();
    for e in doc.model_space_entities() {
        if !selection.is_empty() && !selection.contains(&e.common().handle) {
            continue;
        }
        let Some(p) = DrawingPoint::read(e) else { continue };
        out.push(SurveyPoint::from_drawing(p, ctx, || (out.len() + 1).to_string()));
    }
    out
}

pub fn export(opt: &super::CivielOptions, path: Option<std::path::PathBuf>) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let doc = super::document(&["punten"], &[])?;
    let sel: HashSet<Handle> = crate::bridge::selection()?.into_iter().collect();
    let mut points = collect(&doc, &ctx, &sel);
    let height_unit = height_unit(&ctx);
    points.iter_mut().filter_map(|p| p.z.as_mut()).for_each(|z| *z /= height_unit.metres);
    if points.is_empty() {
        return Err(tr("geen punten (POINT) in de tekening of de selectie", "no points (POINT) in the drawing or the selection").into());
    }
    let path = path.unwrap_or_else(|| crate::bridge::beside_drawing("punten.csv"));
    let format = if opt.format == Format::Auto { Format::Penzd } else { opt.format };
    let path = crate::output::write(&path, write(&points, format))?;
    super::api::note("punten", points.len());
    super::api::note("bestand", path.to_string_lossy().into_owned());
    Ok(crate::lang::tr_format!("{} punten ({}) opgeslagen in {}.", "{} points ({}) saved in {}.", points.len(), format.short(), path.display()))
}

pub fn next_number(doc: &CadDocument) -> usize {
    doc.model_space_entities()
        .filter_map(DrawingPoint::read)
        .filter(|p| p.survey)
        .filter_map(|p| p.number)
        .filter_map(|n| n.trim().parse::<usize>().ok())
        .max()
        .map(|n| n + 1)
        .unwrap_or(1)
}

pub struct Placer {
    ctx: Ctx,
    maaiveld: Option<Maaiveld>,
    next: Option<usize>,
}

impl Placer {
    pub fn new(opt: &super::CivielOptions) -> Result<Placer, String> {
        Ok(Placer { ctx: Ctx::new(opt)?, next: None, maaiveld: None })
    }

    pub fn place(&mut self, at: XY) -> Result<String, String> {
        self.place_with(at, None, None, String::new())
    }

    pub fn prepare(&mut self) -> Result<(), String> {
        let doc = super::document(&["tin", "punten"], &[])?;
        let ground = Maaiveld::find(&self.ctx, &doc)?;
        self.maaiveld = Some(ground);
        self.next.get_or_insert_with(|| next_number(&doc));
        Ok(())
    }

    pub fn place_with(&mut self, at: XY, z: Option<f64>, name: Option<String>, code: String) -> Result<String, String> {
        let next = match self.next {
            Some(n) if z.is_some() || self.maaiveld.is_some() => n,
            _ => {
                let needs: &[&str] = if z.is_some() { &["punten"] } else { &["tin", "punten"] };
                let doc = super::document(needs, &[])?;
                if z.is_none() {
                    self.maaiveld = Some(Maaiveld::find(&self.ctx, &doc)?);
                }
                self.next.unwrap_or_else(|| next_number(&doc))
            }
        };
        let mut ground = self.maaiveld.as_mut().filter(|_| z.is_none());
        if let Some(Maaiveld::Tin(g)) = ground.as_deref_mut() {
            g.reset();
        }
        let (height, source, reference) = match ground.as_deref_mut() {
            Some(g) => match g.height(at, self.ctx.f) {
                Some(h) => {
                    g.credit()?;
                    (Some(h), g.label(), g.reference())
                }
                None => (None, g.error().unwrap_or_else(|| g.label()), HeightReference::default()),
            },
            None => (z, crate::lang::tr("handmatig", "manual").to_owned(), HeightReference::default()),
        };
        let q = self.ctx.from_drawing(at);
        let p = SurveyPoint { name: name.unwrap_or_else(|| next.to_string()), e: q[0], n: q[1], z: height, code };
        let mut out = Out::default();
        let origin = if z.is_none() && height.is_some() { source.as_str() } else { "CIV_POINT" };
        draw_referenced(&self.ctx, std::slice::from_ref(&p), origin, &reference, &mut out)?;
        let handles = out.append(&tr_format!("Punt {}", "Point {}", p.name))?;
        index_points(&handles, 1);
        self.next = Some(next + 1);
        Ok(match height {
            Some(h) => tr_format!("Punt {}: {} m ({source}).", "Point {}: {} m ({source}).", p.name, nap(h, 2)),
            None => tr_format!("Punt {}: geen hoogte op deze plek ({source}).", "Point {}: no height at this place ({source}).", p.name),
        })
    }
}

macro_rules! t {
    ($nl:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if crate::lang::current() == crate::lang::Lang::Nl { format!($nl $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Stuurcodes {
    #[serde(default)]
    pub begin: Vec<String>,
    #[serde(default)]
    pub einde: Vec<String>,
    #[serde(default)]
    pub sluiten: Vec<String>,
    #[serde(default)]
    pub vervolg: Vec<String>,
    #[serde(default)]
    pub boog: Vec<String>,
    #[serde(default)]
    pub einde_boog: Vec<String>,
    #[serde(default)]
    pub boogpunt: Vec<String>,
    #[serde(default)]
    pub scheiding: String,
    #[serde(default = "yes")]
    pub lijnnummers: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CodeDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tin: Option<String>,
    pub code: String,
    pub soort: String,
    #[serde(default)]
    pub omschrijving: String,
    #[serde(default)]
    pub nlcs: Option<String>,
    #[serde(default)]
    pub laag: Option<String>,
    #[serde(default)]
    pub symbool: Option<String>,
    #[serde(default)]
    pub attributen: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeKind {
    Point,
    Line,
    Text,
    Ignore,
}

impl CodeDef {
    fn symbol(&self) -> &str {
        self.symbool.as_deref().unwrap_or("cirkel")
    }

    pub fn kind(&self) -> CodeKind {
        match self.soort.to_ascii_lowercase().as_str() {
            "lijn" | "line" => CodeKind::Line,
            "tekst" | "text" => CodeKind::Text,
            "negeren" | "ignore" => CodeKind::Ignore,
            _ => CodeKind::Point,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CodeTable {
    #[serde(default)]
    pub versie: u32,
    #[serde(default)]
    pub toelichting: String,
    pub stuurcodes: Stuurcodes,
    pub codes: Vec<CodeDef>,
    #[serde(skip)]
    pub bron: String,
    #[serde(skip)]
    pub waarschuwingen: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Begin,
    End,
    Close,
    Continue,
    ArcBegin,
    ArcEnd,
    ArcPoint,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Coded {
    pub def: usize,
    pub line: String,
    pub controls: Vec<Control>,
    pub params: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CodeOptions {
    pub table: Option<std::path::PathBuf>,
}

pub const BUILTIN_CODES: &str = include_str!("../../assets/landmeten/codes.json");

impl CodeTable {
    pub fn builtin() -> CodeTable {
        let mut t: CodeTable = serde_json::from_str(BUILTIN_CODES).expect("assets/landmeten/codes.json");
        t.bron = crate::lang::tr("ingebouwde codetabel", "built-in code table").into();
        t
    }

    pub fn parse(text: &str, bron: &str) -> Result<CodeTable, String> {
        let mut t: CodeTable = serde_json::from_str(text).map_err(|e| t!("codetabel {bron} onleesbaar: {e}", "code table {bron} unreadable: {e}"))?;
        let mut empty = 0;
        t.codes.retain(|c| {
            if c.code.trim().is_empty() {
                empty += 1;
                false
            } else {
                true
            }
        });
        if empty > 0 {
            t.waarschuwingen.push(t!("{empty} lege code(s) overgeslagen", "{empty} empty code(s) skipped"));
        }
        if t.codes.is_empty() {
            return Err(t!("codetabel {bron} heeft geen codes", "code table {bron} has no codes"));
        }
        t.bron = bron.to_string();
        Ok(t)
    }

    pub fn user_path() -> std::path::PathBuf {
        crate::settings::path().with_file_name("landmeten").join("codes.json")
    }

    pub fn load(path: Option<&std::path::Path>) -> Result<CodeTable, String> {
        let user = Self::user_path();
        let file = match path {
            Some(p) => p.to_path_buf(),
            None if user.exists() => user,
            None => {
                if let Some(dir) = user.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&user, BUILTIN_CODES);
                return Ok(Self::builtin());
            }
        };
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        Self::parse(&text, &file.display().to_string())
    }

    fn control(&self, word: &str) -> Option<Control> {
        let c = &self.stuurcodes;
        let is = |list: &[String]| list.iter().any(|t| t.eq_ignore_ascii_case(word));
        if is(&c.begin) {
            Some(Control::Begin)
        } else if is(&c.einde) {
            Some(Control::End)
        } else if is(&c.sluiten) {
            Some(Control::Close)
        } else if is(&c.vervolg) {
            Some(Control::Continue)
        } else if is(&c.boog) {
            Some(Control::ArcBegin)
        } else if is(&c.einde_boog) {
            Some(Control::ArcEnd)
        } else if is(&c.boogpunt) {
            Some(Control::ArcPoint)
        } else {
            None
        }
    }

    pub fn read(&self, desc: &str) -> Option<Coded> {
        let mut words = desc.split_whitespace();
        let first = words.next()?;
        let sep = self.stuurcodes.scheiding.as_str();
        let mut glued: Vec<&str> = if sep.is_empty() { vec![first] } else { first.split(sep).filter(|w| !w.is_empty()).collect() };
        if glued.is_empty() {
            return None;
        }
        let token = glued.remove(0);
        let (def, line) = match self.codes.iter().position(|c| c.code.eq_ignore_ascii_case(token)) {
            Some(i) => (i, String::new()),
            None if self.stuurcodes.lijnnummers => {
                let up = token.to_ascii_uppercase();
                let (i, c) = self
                    .codes
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        let k = c.code.to_ascii_uppercase();
                        up.len() > k.len() && up.starts_with(&k) && up[k.len()..].chars().all(|ch| ch.is_ascii_digit())
                    })
                    .max_by_key(|(_, c)| c.code.len())?;
                (i, token[c.code.len()..].to_string())
            }
            None => return None,
        };
        let mut controls = Vec::new();
        let mut params = Vec::new();
        for w in glued.into_iter().chain(words) {
            match self.control(w) {
                Some(c) => controls.push(c),
                None => params.push(w.to_string()),
            }
        }
        Some(Coded { def, line, controls, params })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcMark {
    None,
    Begin,
    End,
    On,
}

impl ArcMark {
    fn of(controls: &[Control]) -> Self {
        if controls.contains(&Control::ArcBegin) {
            ArcMark::Begin
        } else if controls.contains(&Control::ArcEnd) {
            ArcMark::End
        } else if controls.contains(&Control::ArcPoint) {
            ArcMark::On
        } else {
            ArcMark::None
        }
    }
}

#[derive(Clone, Debug)]
pub struct Figure {
    pub def: usize,
    pub line: String,
    pub nodes: Vec<([f64; 3], ArcMark)>,
    indices: Vec<usize>,
    pub names: Vec<String>,
    pub closed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Linework {
    pub figures: Vec<Figure>,
    pub symbols: Vec<(usize, usize, Vec<String>)>,
    pub texts: Vec<(usize, usize, Vec<String>)>,
    pub unknown: std::collections::BTreeMap<String, usize>,
    pub single: usize,
}

pub fn linework(table: &CodeTable, points: &[SurveyPoint]) -> Linework {
    collect_lines(table, points, None)
}

pub(super) fn collect_lines(table: &CodeTable, points: &[SurveyPoint], gaps: Option<&HashSet<usize>>) -> Linework {
    let mut lw = Linework::default();
    let mut open: HashMap<(usize, String), usize> = HashMap::new();
    let mut interrupted = HashSet::new();
    for (i, p) in points.iter().enumerate() {
        let Some(c) = table.read(&p.code) else {
            if let Some(w) = p.code.split_whitespace().next() {
                *lw.unknown.entry(w.to_string()).or_default() += 1;
            }
            continue;
        };
        match table.codes[c.def].kind() {
            CodeKind::Ignore => {}
            CodeKind::Point => lw.symbols.push((c.def, i, c.params)),
            CodeKind::Text => lw.texts.push((c.def, i, c.params)),
            CodeKind::Line => {
                let key = (c.def, c.line.clone());
                let has = |k: Control| c.controls.contains(&k);
                let omitted = gaps.is_some_and(|indices| indices.contains(&i));
                if has(Control::Begin) {
                    open.remove(&key);
                    interrupted.remove(&key);
                }
                if omitted || (gaps.is_some() && p.z.is_none()) {
                    if has(Control::End) || has(Control::Close) {
                        open.remove(&key);
                        interrupted.remove(&key);
                    } else if omitted || has(Control::Begin) {
                        open.remove(&key);
                        interrupted.insert(key);
                    }
                    continue;
                }
                let f = match open.get(&key) {
                    Some(&f) => f,
                    None => {
                        lw.figures.push(Figure { def: c.def, line: c.line.clone(), nodes: Vec::new(), indices: Vec::new(), names: Vec::new(), closed: false });
                        open.insert(key.clone(), lw.figures.len() - 1);
                        lw.figures.len() - 1
                    }
                };
                let mark = ArcMark::of(&c.controls);
                let fig = &mut lw.figures[f];
                fig.indices.push(i);
                fig.nodes.push(([p.e, p.n, p.z.unwrap_or(0.0)], mark));
                fig.names.push(p.name.clone());
                if has(Control::Close) {
                    fig.closed = !interrupted.remove(&key);
                    open.remove(&key);
                } else if has(Control::End) {
                    interrupted.remove(&key);
                    open.remove(&key);
                }
            }
        }
    }
    let before = lw.figures.len();
    lw.figures.retain(|f| f.nodes.len() >= 2);
    lw.single = before - lw.figures.len();
    lw
}

pub fn arc3(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Vec<[f64; 3]> {
    let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let span = (c[0] - a[0]).hypot(c[1] - a[1]).max(1e-9);
    if cross.abs() < 1e-6 * span * span {
        return vec![b, c];
    }
    let (bx, by) = (b[0] - a[0], b[1] - a[1]);
    let (cx, cy) = (c[0] - a[0], c[1] - a[1]);
    let bb = bx * bx + by * by;
    let cc = cx * cx + cy * cy;
    let ux = a[0] + (bb * cy - cc * by) / (2.0 * cross);
    let uy = a[1] + (bx * cc - cx * bb) / (2.0 * cross);
    let r = (a[0] - ux).hypot(a[1] - uy);
    let ang = |p: [f64; 3]| (p[1] - uy).atan2(p[0] - ux);
    let ccw = cross > 0.0;
    let sweep = |from: f64, to: f64| {
        let mut s = to - from;
        if ccw {
            while s <= 0.0 {
                s += std::f64::consts::TAU;
            }
        } else {
            while s >= 0.0 {
                s -= std::f64::consts::TAU;
            }
        }
        s
    };
    let mut out = Vec::new();
    for (p, q) in [(a, b), (b, c)] {
        let (a0, s) = (ang(p), sweep(ang(p), ang(q)));
        let n = ((s.abs() / 5f64.to_radians()).ceil() as usize).max(((s.abs() * r) / 0.5).ceil() as usize).clamp(1, 360);
        for k in 1..=n {
            let t = k as f64 / n as f64;
            if k == n {
                out.push(q);
            } else {
                let th = a0 + s * t;
                out.push([ux + r * th.cos(), uy + r * th.sin(), p[2] + (q[2] - p[2]) * t]);
            }
        }
    }
    out
}

impl Figure {
    pub fn points(&self) -> Vec<[f64; 3]> {
        let n = self.nodes.len();
        let p = |i: usize| self.nodes[i].0;
        let mut out: Vec<[f64; 3]> = Vec::with_capacity(n);
        let push = |out: &mut Vec<[f64; 3]>, q: [f64; 3]| {
            if out.last() != Some(&q) {
                out.push(q);
            }
        };
        let mut i = 0;
        while i < n {
            let (q, mark) = self.nodes[i];
            push(&mut out, q);
            match mark {
                ArcMark::Begin if i + 2 < n || (i + 1 < n && self.nodes[i + 1].1 == ArcMark::End) => {
                    let end = (i + 1..n).find(|&j| self.nodes[j].1 == ArcMark::End).unwrap_or(i + 2).min(n - 1);
                    let mut k = i;
                    while k + 2 <= end {
                        for v in arc3(p(k), p(k + 1), p(k + 2)) {
                            push(&mut out, v);
                        }
                        k += 2;
                    }
                    if k < end {
                        push(&mut out, p(end));
                    }
                    if self.nodes[end].1 == ArcMark::Begin && end > i {
                        i = end;
                        out.pop();
                        continue;
                    }
                    i = end + 1;
                }
                ArcMark::On if i > 0 && i + 1 < n => {
                    out.pop();
                    for v in arc3(p(i - 1), q, p(i + 1)) {
                        push(&mut out, v);
                    }
                    i += 2;
                }
                _ => i += 1,
            }
        }
        out
    }
}

fn code_layer(ctx: &Ctx, def: &CodeDef, el: Element) -> Result<crate::nlcs::LayerSpec, String> {
    if let Some(name) = def.laag.as_deref().filter(|n| !n.trim().is_empty()) {
        return Ok(crate::nlcs::LayerSpec {
            name: name.trim().to_string(),
            color: 7,
            rgb: crate::nlcs::color_rgb(7),
            true_color: None,
            lineweight: None,
            linetype: "CONTINUOUS".into(),
            object_id: 0,
        });
    }
    let nlcs = def.nlcs.as_deref().unwrap_or("OG TOPOGRAFIE");
    let (group, name) = nlcs.trim().split_once(char::is_whitespace).ok_or_else(|| t!("code {}: nlcs \"{nlcs}\" moet \"HOOFDGROEP OBJECT\" zijn", "code {}: nlcs \"{nlcs}\" must be \"GROUP OBJECT\"", def.code))?;
    ctx.layer(group.trim(), name.trim(), el)
}

pub enum SymbolShape {
    Circle([f64; 2], f64),
    Poly(Vec<[f64; 2]>, bool),
}

pub const SYMBOLS: &[&str] = &["boom", "put", "kolk", "lichtmast", "paal", "bord", "brandkraan", "afsluiter", "kast", "verkeerslicht", "waterpeil", "kruis", "cirkel", "vierkant", "driehoek"];

pub fn symbol_shapes(name: &str) -> Vec<SymbolShape> {
    use SymbolShape::*;
    let rect = |w: f64, h: f64| Poly(vec![[-w / 2.0, -h / 2.0], [w / 2.0, -h / 2.0], [w / 2.0, h / 2.0], [-w / 2.0, h / 2.0]], true);
    let line = |a: [f64; 2], b: [f64; 2]| Poly(vec![a, b], false);
    match name.to_ascii_lowercase().as_str() {
        "boom" => vec![Circle([0.0, 0.0], 1.5), Circle([0.0, 0.0], 0.15)],
        "put" => vec![Circle([0.0, 0.0], 1.0), line([-1.0, 0.0], [1.0, 0.0])],
        "kolk" => vec![rect(1.6, 0.8), line([-0.8, -0.4], [0.8, 0.4])],
        "lichtmast" => vec![Circle([0.0, 0.0], 0.5), line([0.5, 0.0], [1.8, 0.0]), Circle([2.1, 0.0], 0.3)],
        "paal" => vec![Circle([0.0, 0.0], 0.4)],
        "bord" => vec![line([0.0, 0.0], [0.0, 1.2]), Poly(vec![[-0.8, 1.2], [0.8, 1.2], [0.0, 2.6]], true)],
        "brandkraan" => vec![Circle([0.0, 0.0], 1.0), line([-0.5, -0.6], [-0.5, 0.6]), line([0.5, -0.6], [0.5, 0.6]), line([-0.5, 0.0], [0.5, 0.0])],
        "afsluiter" => vec![rect(1.2, 1.2), line([-0.6, -0.6], [0.6, 0.6]), line([-0.6, 0.6], [0.6, -0.6])],
        "kast" => vec![rect(1.6, 1.0), line([-0.8, -0.5], [0.8, 0.5])],
        "verkeerslicht" => vec![rect(0.8, 2.0), Circle([0.0, 0.6], 0.25), Circle([0.0, 0.0], 0.25), Circle([0.0, -0.6], 0.25)],
        "waterpeil" => vec![Poly(vec![[0.0, 0.0], [0.8, 1.2], [-0.8, 1.2]], true), line([-1.2, 0.0], [1.2, 0.0])],
        "kruis" => vec![line([-0.8, 0.0], [0.8, 0.0]), line([0.0, -0.8], [0.0, 0.8])],
        "vierkant" => vec![rect(1.2, 1.2)],
        "driehoek" => vec![Poly(vec![[-0.7, -0.5], [0.7, -0.5], [0.0, 0.8]], true)],
        _ => vec![Circle([0.0, 0.0], 0.8)],
    }
}

pub fn survey_block_shape(block: &str) -> Option<String> {
    let shape = block.get(..11).filter(|p| p.eq_ignore_ascii_case("OI_SYMBOOL_")).and(block.get(11..))?.to_ascii_lowercase();
    SYMBOLS.contains(&shape.as_str()).then_some(shape)
}

fn symbol_block(name: &str) -> (String, String) {
    let shape = if SYMBOLS.contains(&name.to_ascii_lowercase().as_str()) { name.to_ascii_lowercase() } else { "cirkel".into() };
    let block = format!("OI_SYMBOOL_{}", shape.to_ascii_uppercase());
    (shape, block)
}

pub(crate) fn ensure_symbol(name: &str) -> Result<String, String> {
    use ocs_plugin_api::host::codec::{Circle, Color, LineWeight, LwPolyline, Vector2, Vector3};
    use ocs_plugin_api::host::TableOperation;
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    let (shape, block) = symbol_block(name);
    let t = crate::bridge::target().ok_or_else(|| crate::lang::tr("geen tekening actief", "no drawing active").to_string())?;
    let table = |op: TableOperation| -> Result<(), String> {
        match t.sender.request(PluginRequest::TableOperation { operation: op }) {
            Ok(PluginResponse::TableResult(Ok(_))) => Ok(()),
            Ok(PluginResponse::TableResult(Err(e))) | Ok(PluginResponse::Error(e)) => Err(e),
            Ok(other) => Err(format!("{other:?}")),
            Err(e) => Err(e.to_string()),
        }
    };
    if !crate::bridge::block_exists(&block) {
        let description = t!("Open Infra meetsymbool {shape} (papiermillimeters)", "Open Infra survey symbol {shape} (paper millimetres)");
        let geometry: Vec<EntityType> = symbol_shapes(&shape)
            .into_iter()
            .map(|s| {
                let mut e = match s {
                    SymbolShape::Circle(c, r) => EntityType::Circle(Circle::from_center_radius(Vector3::new(c[0], c[1], 0.0), r)),
                    SymbolShape::Poly(pts, closed) => {
                        let mut lw = LwPolyline::new();
                        for p in pts {
                            lw.add_point_with_bulge(Vector2::new(p[0], p[1]), 0.0);
                        }
                        lw.is_closed = closed;
                        EntityType::LwPolyline(lw)
                    }
                };
                let c = e.common_mut();
                c.layer = "0".into();
                c.color = Color::ByBlock;
                c.line_weight = LineWeight::ByBlock;
                e
            })
            .collect();
        let handles = crate::bridge::add_entities_handles(&format!("Open Infra: {block}"), geometry)?;
        table(TableOperation::BlockCreate { name: block.clone(), entities: handles, base_point: [0.0, 0.0, 0.0], erase_originals: true, description: Some(description) })?;
        table(TableOperation::BlockModify { name: block.clone(), description: None, explodable: None, scale_uniformly: Some(true) })?;
    }
    Ok(block)
}

#[derive(Debug, Default)]
pub struct CodeCounts {
    pub lines: usize,
    pub planar: usize,
    pub symbols: usize,
    pub texts: usize,
}


type Observation<'a> = dyn Fn(usize) -> (HeightReference, Option<Handle>) + 'a;

type OutPerSource = std::collections::BTreeMap<String, Out>;

fn draw_codes_from(
    ctx: &Ctx, table: &CodeTable, lw: &Linework, points: &[SurveyPoint], source: &dyn Fn(&[usize]) -> String, out: &mut OutPerSource,
    observation: &Observation,
) -> Result<CodeCounts, String> {
    use ocs_plugin_api::host::codec::entities::{Insert, Polyline3D};
    let f = ctx.f;
    let mut n = CodeCounts::default();
    let mut blocks: HashMap<String, String> = HashMap::new();
    for fig in &lw.figures {
        let def = &table.codes[fig.def];
        let spec = code_layer(ctx, def, Element::G)?;
        let pts = fig.points();
        let mut pairs = vec![("code", def.code.clone()), ("omschrijving", def.omschrijving.clone()), ("punten", fig.names.join(";"))];
        if !fig.line.is_empty() {
            pairs.push(("lijnnummer", fig.line.clone()));
        }
        let source = source(&fig.indices);
        if !source.is_empty() {
            pairs.push(("bron", source.clone()));
        }
        let observed: Option<Vec<_>> = fig.indices.iter().map(|&i| observation(i).1.map(super::heights::observation_key)).collect();
        if let Some(observed) = observed.map(|o| o.join(";")).filter(|o| super::heights::OBSERVATIONS.len() + 1 + o.len() <= 255) {
            pairs.push((super::heights::OBSERVATIONS, observed));
        }
        let mut e = if fig.indices.iter().all(|&i| points[i].z.is_some()) {
            let mut refs = HeightReferences::default();
            for &i in &fig.indices {
                refs.add(observation(i).0);
            }
            refs.for_calculation()?.write(&mut pairs);
            let mut pl = Polyline3D::from_points(pts.iter().map(|p| v3(ctx.to_drawing([p[0], p[1]]), p[2] * f)).collect());
            pl.flags.closed = fig.closed;
            EntityType::Polyline3D(pl)
        } else {
            n.planar += 1;
            let xy: Vec<_> = pts.iter().map(|p| ctx.to_drawing([p[0], p[1]])).collect();
            crate::emit::polyline(&xy, fig.closed, !fig.closed, &spec.name, ctx.k, None)
        };
        let c = e.common_mut();
        c.layer = spec.name.clone();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        c.extended_data.add_record(record(&pairs));
        out.entry(source).or_default().put(&spec, [e]);
        n.lines += 1;
    }
    let attributes = |def: &CodeDef, params: &[String]| -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = def.attributen.iter().zip(params).map(|(k, p)| (k.clone(), p.clone())).collect();
        if params.len() > def.attributen.len() {
            v.push(("parameters".into(), params[def.attributen.len()..].join(" ")));
        }
        v
    };
    for (d, i, params) in &lw.symbols {
        let def = &table.codes[*d];
        let p = &points[*i];
        let spec = code_layer(ctx, def, Element::S)?;
        let symbol = def.symbol();
        let block = match blocks.get(symbol) {
            Some(b) => b.clone(),
            None => {
                let b = ensure_symbol(symbol)?;
                blocks.insert(symbol.to_string(), b.clone());
                b
            }
        };
        let at = ctx.to_drawing([p.e, p.n]);
        let ins = Insert::new(block, v3(at, p.z.unwrap_or(0.0) * f)).with_scale(ctx.k, ctx.k, ctx.k);
        let mut e = EntityType::Insert(ins);
        let attrs = attributes(def, params);
        let mut pairs: Vec<(&str, String)> = vec![("code", def.code.clone()), ("omschrijving", def.omschrijving.clone()), ("puntnummer", p.name.clone())];
        pairs.extend(attrs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        if p.z.is_some() {
            let refs = HeightReferences::from(observation(*i).0);
            let mut evidence = Vec::new();
            refs.for_calculation()?.write(&mut evidence);
            for (key, value) in evidence {
                pairs.push((key, value));
            }
        }
        let c = e.common_mut();
        c.layer = spec.name.clone();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        let d = record(&pairs);
        if !d.is_empty() {
            c.extended_data.add_record(d);
        }
        out.entry(source(&[*i])).or_default().put(&spec, [e]);
        n.symbols += 1;
    }
    for (d, i, params) in &lw.texts {
        let def = &table.codes[*d];
        let p = &points[*i];
        if params.is_empty() {
            continue;
        }
        let spec = code_layer(ctx, def, Element::T)?;
        let at = ctx.to_drawing([p.e, p.n]);
        let d = record(&[("code", def.code.clone()), ("puntnummer", p.name.clone())]);
        let mut t = ctx.text(at, &params.join(" "), CODE_TEXT_MM, 0.0, &spec, Some(&d));
        if let EntityType::Text(tx) = &mut t {
            tx.horizontal_alignment = TextHorizontalAlignment::Left;
        }
        out.entry(source(&[*i])).or_default().put(&spec, [t]);
        n.texts += 1;
    }
    Ok(n)
}

pub fn apply_codes(ctx: &Ctx, table: &CodeTable, points: &[SurveyPoint], source: &str, replace: bool) -> Result<String, String> {
    let earlier: Option<Vec<EarlierPoint>> = replace.then(|| points.iter().map(EarlierPoint::unmoved).collect());
    apply_codes_from(ctx, table, points, source, earlier.as_deref().map_or(Before::Compared { complete: false }, Before::Replaced), &|_| None, &|_| (HeightReference::default(), None))
}

#[derive(Clone, Copy)]
enum Before<'a> {
    Replaced(&'a [EarlierPoint<'a>]),
    Compared { complete: bool },
}

fn apply_codes_from(
    ctx: &Ctx, table: &CodeTable, points: &[SurveyPoint], source: &str, before: Before,
    file_of: &dyn Fn(usize) -> Option<String>, observation: &Observation,
) -> Result<String, String> {
    let lw = linework(table, points);
    let label = format!("Codes {source}");
    let (n, replaced) = crate::bridge::with_import_undo(&label, || {
        let file_of_all = |points: &[usize]| {
            let (first, others) = points.split_first()?;
            file_of(*first).filter(|file| others.iter().all(|&i| file_of(i).as_ref() == Some(file)))
        };
        let mut out = OutPerSource::new();
        let n = draw_codes_from(ctx, table, &lw, points, &|points| file_of_all(points).unwrap_or_else(|| source.to_owned()), &mut out, observation)?;
        if out.is_empty() {
            out.insert(source.to_owned(), Out::default());
        }
        let old: Vec<Handle> = match before {
            Before::Replaced(_) => crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect(),
            Before::Compared { .. } => Vec::new(),
        };
        let leaving = crate::identity::Retiring::of(&crate::bridge::entities_together(&old)?.into_iter().flatten().collect::<Vec<_>>());
        leaving.announce_same_only();
        let write = || {
            let mut index = Vec::new();
            for (source, out) in out {
                let label = format!("Codes {source}");
                index.extend(match before {
                    Before::Compared { complete } => {
                        let delivery = crate::bridge::Delivery { apart: |e| !from_codes(e), ..from_a_file(&source, complete, true, crs::Position::made_in_the_drawing()) };
                        crate::bridge::refresh_own(&label, "Landmeten", out.into_entities(), &delivery)?.placed
                    }
                    Before::Replaced(_) if out.is_empty() => Vec::new(),
                    Before::Replaced(_) => out.write_from(&label, "Landmeten", crs::Position::made_in_the_drawing())?.drawn,
                });
            }
            Ok::<_, String>(index)
        };
        let mut index = match write() {
            Ok(index) => index,
            Err(e) => {
                leaving.done(None);
                return Err(e);
            }
        };
        super::api::note("elementen", index.len());
        let replaced = match before {
            Before::Replaced(points) => crate::bridge::remove_recorded(&label, &old, |drawn| earlier::as_their_points_put_them(ctx, table, points, drawn)),
            Before::Compared { .. } => Ok(crate::bridge::Replaced::default()),
        };
        match &replaced {
            Ok(replaced) => {
                let stays: HashSet<Handle> = replaced.kept.iter().chain(&replaced.unsure).chain(&replaced.changed).copied().collect();
                leaving.done(old.iter().copied().filter(|h| !stays.contains(h)));
                index.extend(replaced.kept.iter().chain(&replaced.unsure));
            }
            Err(_) => {
                leaving.done(None);
                index.extend(&old);
            }
        }
        crate::bridge::index_add("codes", "", &index, matches!(before, Before::Replaced(_)));
        replaced.map(|replaced| (n, replaced))
    })?;
    let mut per_code: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for f in &lw.figures {
        *per_code.entry(table.codes[f.def].code.as_str()).or_default() += 1;
    }
    super::api::note("lijnen", n.lines);
    let planar = if n.planar > 0 {
        super::api::note("lijnen_2d", n.planar);
        t!(" {} lijn(en) in 2D wegens ontbrekende hoogtes.", " {} line(s) drawn in 2D because elevations are missing.", n.planar)
    } else {
        String::new()
    };
    super::api::note("symbolen", n.symbols);
    super::api::note("teksten", n.texts);
    super::api::note("codetabel", table.bron.clone());
    super::api::note("onbekende_codes", serde_json::to_value(&lw.unknown).unwrap_or_default());
    super::api::note("lijnen_per_code", serde_json::to_value(&per_code).unwrap_or_default());
    let unknown = if lw.unknown.is_empty() {
        String::new()
    } else {
        let list = lw.unknown.iter().map(|(c, k)| format!("{c} ({k}×)")).collect::<Vec<_>>().join(", ");
        t!("; niet in de codetabel: {list}", "; not in the code table: {list}")
    };
    let single = if lw.single > 0 { t!(", {} lijn(en) van één punt overgeslagen", ", {} single-point line(s) skipped", lw.single) } else { String::new() };
    let removed = replaced.removed;
    let mut replaced_text = if removed > 0 { t!(", {removed} oude elementen vervangen", ", {removed} old elements replaced") } else { String::new() };
    if !replaced.changed.is_empty() {
        let kept = replaced.changed.len();
        replaced_text.push_str(&t!(
            ", {kept} oude elementen blijven staan omdat ze sinds het tekenen zijn veranderd of niet als code-uitvoer zijn vastgelegd; verwijder ze zelf als dat de bedoeling is",
            ", {kept} old elements stay as they changed since they were drawn or are not recorded as code output; erase them yourself if that is what you want"
        ));
    }
    if !replaced.unsure.is_empty() {
        let unsure = replaced.unsure.len();
        replaced_text.push_str(&t!(
            ", {unsure} oude elementen uit een eerdere versie blijven staan omdat niet vaststaat dat niemand ze heeft bewerkt: ze liggen niet zoals hun punten ze plaatsen. Dat kan handwerk zijn, maar ook een wijziging in de punten, de codetabel of de schaal; controleer ze en verwijder ze zelf als ze dubbel zijn",
            ", {unsure} old elements from an earlier version stay as it is not certain that nobody edited them: they do not lie as their points place them. That can be manual work, but also a change in the points, the code table or the scale; check them and erase them yourself if they are double"
        ));
    }
    if !replaced.kept.is_empty() {
        let kept = replaced.kept.len();
        replaced_text.push_str(&t!(
            ", {kept} oude elementen blijven staan op een vergrendelde laag of omdat Open CAD Studio ander werk mee zou wissen; ze worden vervangen zodra dat kan",
            ", {kept} old elements stay on a locked layer or as Open CAD Studio would erase other work with them; they are replaced once that is possible"
        ));
    }
    let replaced = replaced_text;
    let skipped = if table.waarschuwingen.is_empty() { String::new() } else { format!("; {}", table.waarschuwingen.join("; ")) };
    Ok(t!(
        "Codes ({}): {} lijnen, {} symbolen, {} teksten{single}{replaced}{unknown}{skipped}.{planar}",
        "Codes ({}): {} lines, {} symbols, {} texts{single}{replaced}{unknown}{skipped}.{planar}",
        table.bron,
        n.lines,
        n.symbols,
        n.texts
    ))
}

pub(super) fn place_in_survey() -> impl Fn(Handle) -> (usize, u64) {
    let surveyed: HashMap<Handle, usize> = crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "punten").flat_map(|(_, _, h)| h).enumerate().map(|(at, h)| (h, at)).collect();
    move |handle| (surveyed.get(&handle).copied().unwrap_or(usize::MAX), u64::from(handle))
}

pub fn apply_in_drawing(opt: &super::CivielOptions, codes: CodeOptions) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let table = CodeTable::load(codes.table.as_deref())?;
    let doc = super::document(&["punten"], &[])?;
    let sel: HashSet<Handle> = crate::bridge::selection()?.into_iter().collect();
    let mut found = Vec::new();
    for e in doc.model_space_entities() {
        let h = e.common().handle;
        if !sel.is_empty() && !sel.contains(&h) {
            continue;
        }
        let Some(p) = DrawingPoint::read(e).filter(|p| p.code.is_some()) else { continue };
        found.push((e, SurveyPoint::from_drawing(p, &ctx, String::new)));
    }
    if found.is_empty() {
        return Err(crate::lang::tr("geen meetpunten met een code in de tekening of de selectie", "no survey points with a code in the drawing or the selection").into());
    }
    let place = place_in_survey();
    found.sort_by_key(|(e, _)| place(e.common().handle));
    let (entities, points): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    super::api::note("punten", points.len());
    let earlier: Option<Vec<EarlierPoint>> = sel.is_empty().then(|| entities.iter().zip(&points).map(|(e, p)| EarlierPoint::read(e, p)).collect());
    apply_codes_from(&ctx, &table, &points, &t!("{} punten", "{} points", points.len()), earlier.as_deref().map_or(Before::Compared { complete: false }, Before::Replaced),
        &|i| data_value(entities[i], "bron").filter(|file| !file.is_empty()), &|i| (HeightReference::from_object(entities[i]), Some(entities[i].common().handle)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_coded_survey_puts_its_linework_and_symbols_in_its_layer_group() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let file = std::env::temp_dir().join(format!("ois-143-meting-{}.txt", std::process::id()));
            std::fs::write(&file, "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n3;105005;425005;1,0;SBM Eik 30\n").unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_301, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
            });
            let _ = std::fs::remove_file(&file);
            let groups = drawing.groups.lock().unwrap().clone();
            assert_eq!(groups.len(), 1, "{groups:?}");
            assert_eq!(groups[0].0, "Landmeten");
            let doc = drawing.doc.lock().unwrap();
            let drawn: HashSet<String> = doc.model_space_entities().map(|e| e.common().layer.clone()).collect();
            assert!(drawn.len() >= 3, "points, kerb and tree: {drawn:?}");
            assert!(drawn.iter().all(|l| groups[0].1.contains(l)), "{drawn:?} outside {:?}", groups[0].1);
        });
    }

    #[test]
    fn a_coded_survey_is_one_undo_step_with_its_layer_group() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let file = std::env::temp_dir().join(format!("ois-143-stap-{}.txt", std::process::id()));
            std::fs::write(&file, "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n3;105005;425005;1,0;SBM Eik 30\n").unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_302, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
            });
            let _ = std::fs::remove_file(&file);
            let group = "Landmeten B-XX-GR-BOOM-S B-XX-OG-HOOGTEPUNT-S B-XX-OG-HOOGTEPUNT-T B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G";
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", "record", &format!("LAYERGROUP ADD {group}"), &format!("LAYERGROUP NEW {group}"), "end"]);
        });
    }

    #[test]
    fn a_survey_keeps_its_symbol_blocks_and_makes_them_again_after_undo() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let file = std::env::temp_dir().join(format!("ois-143-boom-{}.txt", std::process::id()));
            std::fs::write(&file, "3;105005;425005;1,0;SBM Eik 30\n").unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let import = || {
                let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_305, unit_factor: 1.0, doc_path: None, writes: Default::default() };
                crate::bridge::with_command_context(target, None, None, || {
                    import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                });
            };
            import();
            assert!(drawing.blocks.lock().unwrap().contains_key("OI_SYMBOOL_BOOM"));
            drawing.blocks.lock().unwrap().insert("OI_SYMBOOL_BOOM".into(), ("Mijn boom".into(), false));
            import();
            assert_eq!(drawing.blocks.lock().unwrap()["OI_SYMBOOL_BOOM"], ("Mijn boom".to_string(), false), "the user's settings");
            drawing.blocks.lock().unwrap().clear();
            import();
            let _ = std::fs::remove_file(&file);
            assert!(drawing.blocks.lock().unwrap().contains_key("OI_SYMBOOL_BOOM"), "a tree insert without its block");
        });
    }

    #[test]
    fn applying_codes_again_on_locked_layers_keeps_the_old_linework() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let text = "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n";
            let file = std::env::temp_dir().join(format!("ois-143-band-{}.txt", std::process::id()));
            std::fs::write(&file, text).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_306, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let codes = || crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect::<Vec<_>>();
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                let old = codes();
                for layer in drawing.doc.lock().unwrap().layers.iter_mut() {
                    layer.flags.locked = true;
                }
                let points = parse(text, Format::Auto).unwrap().points;
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                let table = CodeTable::load(None).unwrap();
                apply_codes(&ctx, &table, &points, "2 punten", true).unwrap();
                let index = codes();
                {
                    let doc = drawing.doc.lock().unwrap();
                    assert!(!old.is_empty() && old.iter().all(|h| doc.get_entity(*h).is_some()), "old linework erased from a locked layer");
                    assert!(old.iter().all(|h| index.contains(h)) && index.len() > old.len(), "{old:?} {index:?}");
                    assert!(index.iter().all(|h| doc.get_entity(*h).is_some()));
                    assert!(doc.layers.iter().all(|l| l.is_locked()));
                }
                for layer in drawing.doc.lock().unwrap().layers.iter_mut() {
                    layer.flags.locked = false;
                }
                apply_codes(&ctx, &table, &points, "2 punten", true).unwrap();
                let imports = crate::bridge::ImportRecord::all();
                let doc = drawing.doc.lock().unwrap();
                assert!(index.iter().all(|h| doc.get_entity(*h).is_none()), "both sets replaced");
                assert_eq!(imports.len(), 2);
                assert!(imports.iter().flat_map(|import| import.handles()).all(|h| doc.get_entity(h).is_some()));
            });
            let _ = std::fs::remove_file(&file);
        });
    }

    #[test]
    fn applying_codes_again_after_a_refused_removal_keeps_both_in_the_index() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let text = "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n";
            let file = std::env::temp_dir().join(format!("ois-143-weigert-{}.txt", std::process::id()));
            std::fs::write(&file, text).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_307, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let codes = || crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect::<Vec<_>>();
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                let old = codes();
                drawing.refuse.lock().unwrap().extend(&old);
                let points = parse(text, Format::Auto).unwrap().points;
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                let table = CodeTable::load(None).unwrap();
                apply_codes(&ctx, &table, &points, "2 punten", true).unwrap();
                let index = codes();
                assert!(old.iter().all(|h| index.contains(h)) && index.len() > old.len(), "{old:?} {index:?}");
                drawing.refuse.lock().unwrap().clear();
                apply_codes(&ctx, &table, &points, "2 punten", true).unwrap();
                let doc = drawing.doc.lock().unwrap();
                assert!(index.iter().all(|h| doc.get_entity(*h).is_none()), "both sets replaced");
            });
            let _ = std::fs::remove_file(&file);
        });
    }

    #[test]
    fn applying_codes_again_keeps_a_kerb_line_joined_with_other_work() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::{CadDocument, Vector3};
        const KERB: &str = "B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G";
        for (tab, lock) in [(149_502, false), (149_503, true)] {
            crate::settings::with_test_file(|| {
                let text = "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n";
                let file = std::env::temp_dir().join(format!("ois-149-join-{tab}-{}.txt", std::process::id()));
                std::fs::write(&file, text).unwrap();
                let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
                let target = crate::bridge::Target { sender: drawing.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
                let codes = || crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect::<Vec<_>>();
                crate::bridge::with_command_context(target, None, None, || {
                    import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                    let old = codes();
                    let kerb = {
                        let mut doc = drawing.doc.lock().unwrap();
                        let kerb = old.iter().copied().find(|h| matches!(doc.get_entity(*h), Some(EntityType::Polyline3D(_)))).expect("a kerb line");
                        let Some(EntityType::Polyline3D(line)) = doc.get_entity_mut(kerb) else { unreachable!() };
                        assert_eq!(line.common.layer, KERB);
                        line.add_vertex(Vector3::new(30.0, 0.0, 1.0));
                        if lock {
                            doc.layers.get_mut(KERB).unwrap().flags.locked = true;
                        }
                        kerb
                    };
                    let points = parse(text, Format::Auto).unwrap().points;
                    let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                    apply_codes(&ctx, &CodeTable::load(None).unwrap(), &points, "2 punten", true).unwrap();
                    let index = codes();
                    let doc = drawing.doc.lock().unwrap();
                    assert!(matches!(doc.get_entity(kerb), Some(EntityType::Polyline3D(line)) if line.vertices.len() == 3), "the joined kerb line stays whole");
                    assert!(!index.contains(&kerb), "{index:?}");
                    assert!(old.iter().filter(|h| **h != kerb).all(|h| doc.get_entity(*h).is_none() || doc.layers.get(&doc.get_entity(*h).unwrap().common().layer).is_some_and(|l| l.is_locked())));
                    assert_eq!(doc.layers.get(KERB).unwrap().is_locked(), lock);
                });
                let _ = std::fs::remove_file(&file);
            });
        }
    }

    #[test]
    fn applying_codes_again_replaces_output_from_before_import_records() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let text = "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n";
            let file = std::env::temp_dir().join(format!("ois-205-ouder-{}.txt", std::process::id()));
            std::fs::write(&file, text).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 205_101, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let codes = || crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect::<Vec<_>>();
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                let old = codes();
                drawing.records.lock().unwrap().retain(|name, _| !name.starts_with("IMPORT-"));
                let points = parse(text, Format::Auto).unwrap().points;
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                let message = apply_codes(&ctx, &CodeTable::load(None).unwrap(), &points, "2 punten", true).unwrap();
                assert!(!message.contains("stay") && !message.contains("blijven"), "{message}");
                let index = codes();
                let doc = drawing.doc.lock().unwrap();
                assert!(!old.is_empty() && old.iter().all(|h| doc.get_entity(*h).is_none()), "old linework replaced");
                assert!(index.iter().all(|h| !old.contains(h) && doc.get_entity(*h).is_some()), "{old:?} {index:?}");
            });
            let _ = std::fs::remove_file(&file);
        });
    }

    #[test]
    fn applying_codes_after_removing_a_survey_leaves_what_the_removal_kept() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::{CadDocument, Vector3};
        crate::settings::with_test_file(|| {
            let text = "1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n";
            let file = std::env::temp_dir().join(format!("ois-205-verwijderd-{}.txt", std::process::id()));
            std::fs::write(&file, text).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 205_104, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let codes = || crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect::<Vec<_>>();
            crate::bridge::with_command_context(target, None, None, || {
                import_coded(&file, &super::super::CivielOptions::default(), Some(CodeOptions { table: None })).unwrap();
                let old = codes();
                let kerb = {
                    let mut doc = drawing.doc.lock().unwrap();
                    let kerb = old.iter().copied().find(|h| matches!(doc.get_entity(*h), Some(EntityType::Polyline3D(_)))).expect("a kerb line");
                    let Some(EntityType::Polyline3D(line)) = doc.get_entity_mut(kerb) else { unreachable!() };
                    line.add_vertex(Vector3::new(30.0, 0.0, 1.0));
                    kerb
                };
                for import in crate::bridge::ImportRecord::all() {
                    crate::bridge::remove_import(&import).unwrap();
                }
                assert!(codes().is_empty(), "{:?}", codes());
                let points = parse(text, Format::Auto).unwrap().points;
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                let message = apply_codes(&ctx, &CodeTable::load(None).unwrap(), &points, "2 punten", true).unwrap();
                assert!(!message.contains("stay") && !message.contains("blijven"), "{message}");
                let doc = drawing.doc.lock().unwrap();
                assert!(matches!(doc.get_entity(kerb), Some(EntityType::Polyline3D(line)) if line.vertices.len() == 3), "the joined kerb line stays");
            });
            let _ = std::fs::remove_file(&file);
        });
    }

    #[test]
    fn applying_codes_is_one_undo_step_with_its_layer_group() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let points = parse("1;105000;425000;1,0;LTRB1 B\n2;105010;425000;1,0;LTRB1\n3;105005;425005;1,0;SBM Eik 30\n", Format::Auto).unwrap().points;
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_304, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            crate::bridge::with_command_context(target, None, None, || {
                let ctx = Ctx::new(&super::super::CivielOptions::default()).unwrap();
                apply_codes(&ctx, &CodeTable::load(None).unwrap(), &points, "3 punten", true).unwrap();
            });
            let group = "Landmeten B-XX-GR-BOOM-S B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G";
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", &format!("LAYERGROUP ADD {group}"), &format!("LAYERGROUP NEW {group}"), "end"]);
        });
    }

    #[test]
    fn point_files_in_all_flavours() {
        let p = parse("puntnr;X;Y;Z;code\n1;105000,12;425000,34;1,23;put\n2;105010,00;425005,00;-0,50;boom eik\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Penzd);
        assert_eq!(p.points[0], SurveyPoint { name: "1".into(), e: 105000.12, n: 425000.34, z: Some(1.23), code: "put".into() });
        assert_eq!(p.points[1].code, "boom eik");
        assert_eq!(p.skipped, 1);
        let p = parse("P1,425000.5,105000.25,2.0,TOP\nP2,425010,105020,2.5,TOP\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Pnezd);
        assert_eq!((p.points[0].e, p.points[0].n), (105000.25, 425000.5));
        let p = parse("105000 425000 1.5\n105001 425001 1.6\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Enzd);
        assert_eq!(p.points[1].name, "2");
        let p = parse("A 105000 425000\n", Format::Penzd).unwrap();
        assert_eq!(p.points[0].z, None);
        let again = parse(&write(&p.points, Format::Penzd), Format::Penzd).unwrap();
        assert_eq!(again.points, p.points);
    }

    fn sp(name: &str, e: f64, n: f64, code: &str) -> SurveyPoint {
        SurveyPoint { name: name.into(), e, n, z: Some(1.0), code: code.into() }
    }

    #[test]
    fn codes_are_read_with_line_numbers_and_controls() {
        let t = CodeTable::builtin();
        let c = t.read("LTRB1 B").unwrap();
        assert_eq!((t.codes[c.def].code.as_str(), c.line.as_str(), c.controls.clone()), ("LTRB", "1", vec![Control::Begin]));
        let c = t.read("LTR131").unwrap();
        assert_eq!((t.codes[c.def].code.as_str(), c.line.as_str()), ("LTR13", "1"));
        let c = t.read("LTR13").unwrap();
        assert_eq!((t.codes[c.def].code.as_str(), c.line.as_str()), ("LTR13", ""));
        let c = t.read("ltrb2/cls").unwrap();
        assert_eq!((c.line.as_str(), c.controls.clone()), ("2", vec![Control::Close]));
        let c = t.read("SBM Eik 70").unwrap();
        assert_eq!(t.codes[c.def].kind(), CodeKind::Point);
        assert_eq!(c.params, vec!["Eik".to_string(), "70".to_string()]);
        assert!(t.read("XYZ12").is_none());
        assert!(t.read("").is_none());
    }

    #[test]
    fn the_default_table_resolves_to_nlcs_and_symbols() {
        let t = CodeTable::builtin();
        let mut seen = HashSet::new();
        for c in &t.codes {
            assert!(seen.insert(c.code.to_ascii_uppercase()), "duplicate code {}", c.code);
            if let Some(n) = &c.nlcs {
                let (g, o) = n.split_once(' ').unwrap();
                assert!(crate::nlcs::object_by_name(g, o).is_some(), "{}: NLCS {n} unknown", c.code);
            }
            if let Some(s) = &c.symbool {
                assert!(SYMBOLS.contains(&s.as_str()), "{}: symbol {s}", c.code);
            }
            assert!(c.code.starts_with('L') == (c.kind() == CodeKind::Line), "{}: L-codes are lines", c.code);
        }
    }

    #[test]
    fn figures_follow_begin_end_close_and_line_numbers() {
        let t = CodeTable::builtin();
        let pts = vec![
            sp("1", 0.0, 0.0, "LTRB1 B"),
            sp("2", 10.0, 0.0, "LTRB2 B"),
            sp("3", 0.0, 10.0, "LTRB1"),
            sp("4", 10.0, 10.0, "LTRB2"),
            sp("5", 0.0, 20.0, "LTRB1 E"),
            sp("6", 5.0, 5.0, "SBM Eik 70"),
            sp("7", 50.0, 0.0, "LTRB1"),
            sp("8", 60.0, 0.0, "LTRB1"),
            sp("9", 100.0, 0.0, "LBGH B"),
            sp("10", 110.0, 0.0, "LBGH"),
            sp("11", 110.0, 10.0, "LBGH CLS"),
            sp("12", 1.0, 1.0, "ONBEKEND 3"),
            sp("13", 1.0, 1.0, "SDMY"),
            sp("14", 200.0, 0.0, "LHK"),
        ];
        let lw = linework(&t, &pts);
        assert_eq!(lw.figures.len(), 4, "{:?}", lw.figures.iter().map(|f| &f.names).collect::<Vec<_>>());
        assert_eq!(lw.figures[0].names, vec!["1", "3", "5"]);
        assert_eq!(lw.figures[1].names, vec!["2", "4"]);
        assert_eq!(lw.figures[2].names, vec!["7", "8"]);
        assert!(lw.figures[3].closed && lw.figures[3].names.len() == 3);
        assert_eq!(lw.symbols.len(), 1);
        assert_eq!(lw.unknown.get("ONBEKEND"), Some(&1));
        assert_eq!(lw.single, 1, "LHK with one point is left out");
        let lw = linework(&t, &[sp("1", 0.0, 0.0, "LKAS"), sp("2", 1.0, 0.0, "LKAS"), sp("3", 5.0, 0.0, "LKAS B"), sp("4", 6.0, 0.0, "LKAS")]);
        assert_eq!(lw.figures.len(), 2);
    }

    #[test]
    fn arcs_pass_through_their_points() {
        let (a, b, c) = ([10.0, 0.0, 0.0], [0.0, 10.0, 1.0], [-10.0, 0.0, 2.0]);
        let pts = arc3(a, b, c);
        assert!(pts.contains(&b) && pts.last() == Some(&c));
        for p in &pts {
            assert!((p[0].hypot(p[1]) - 10.0).abs() < 1e-9, "{p:?}");
            assert!(p[1] >= -1e-9, "the arc runs over the top: {p:?}");
        }
        assert_eq!(arc3([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]).len(), 2);
        let t = CodeTable::builtin();
        let ring = |code: &str, k: usize| {
            let a = k as f64 * std::f64::consts::FRAC_PI_4;
            sp(&k.to_string(), 10.0 * a.cos(), 10.0 * a.sin(), code)
        };
        let lw = linework(&t, &[sp("0", 20.0, 0.0, "LKAS"), ring("LKAS BC", 0), ring("LKAS", 1), ring("LKAS", 2), sp("9", -5.0, 20.0, "LKAS")]);
        let p = lw.figures[0].points();
        assert!(p.len() > 10);
        assert!(p.iter().filter(|q| q[1] > 0.0 && q[1] < 10.0 && q[0] > 0.0).all(|q| (q[0].hypot(q[1]) - 10.0).abs() < 1e-9));
        let lw = linework(&t, &[ring("LKAS BC", 0), ring("LKAS", 1), ring("LKAS", 2), ring("LKAS", 3), ring("LKAS EC", 4)]);
        let p = lw.figures[0].points();
        assert!(p.iter().all(|q| (q[0].hypot(q[1]) - 10.0).abs() < 1e-9));
        assert!((p.last().unwrap()[0] + 10.0).abs() < 1e-9);
        let lw = linework(&t, &[ring("LKAS", 0), ring("LKAS OC", 2), ring("LKAS", 4)]);
        assert!(lw.figures[0].points().iter().all(|q| (q[0].hypot(q[1]) - 10.0).abs() < 1e-9));
    }

    #[test]
    fn a_code_table_skips_an_empty_code() {
        let with_empty = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"SBM","soort":"punt"}]}"#;
        let t = CodeTable::parse(with_empty, "test").unwrap();
        assert_eq!(t.codes.len(), 1);
        assert_eq!(t.codes[0].code, "SBM");
        let only_empty = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"}]}"#;
        assert!(CodeTable::parse(only_empty, "test").is_err());
        let ok = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"SBM","soort":"punt"}]}"#;
        assert!(CodeTable::parse(ok, "test").is_ok());
    }

    #[test]
    fn a_symbol_gets_a_record_only_when_it_has_values() {
        use crate::bridge::replacement_test_host::Drawing;
        let drawing = std::sync::Arc::new(Drawing::new(ocs_plugin_api::host::codec::CadDocument::new(), false));
        let target = crate::bridge::Target { sender: drawing, tab_id: 171_001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        crate::bridge::with_command_context(target, None, None, || {
            let ctx = Ctx::new(&crate::civiel::CivielOptions::default()).unwrap();
            let stuurcodes = Stuurcodes {
                begin: vec!["B".into()],
                einde: vec!["E".into()],
                sluiten: vec!["CLS".into()],
                vervolg: Vec::new(),
                boog: vec!["BC".into()],
                einde_boog: vec!["EC".into()],
                boogpunt: vec!["OC".into()],
                scheiding: "/".into(),
                lijnnummers: true,
            };
            let def = |code: &str| CodeDef { tin: None, code: code.into(), soort: "punt".into(), omschrijving: String::new(), nlcs: None, laag: Some("OI-TEST".into()), symbool: None, attributen: Vec::new() };
            let table = CodeTable { versie: 1, toelichting: String::new(), stuurcodes, codes: vec![def(""), def("SBM")], bron: "test".into(), waarschuwingen: Vec::new() };
            let points = vec![
                SurveyPoint { name: "".into(), e: 105000.0, n: 425000.0, z: Some(1.0), code: "123".into() },
                SurveyPoint { name: "2".into(), e: 105010.0, n: 425005.0, z: Some(1.0), code: "SBM".into() },
            ];
            let lw = linework(&table, &points);
            let mut out = OutPerSource::new();
            draw_codes_from(&ctx, &table, &lw, &points, &|_| "test".into(), &mut out, &|_| (HeightReference::default(), None)).unwrap();
            let entities: Vec<&EntityType> = out["test"].layers.iter().flat_map(|(_, es)| es.iter()).collect();
            assert_eq!(entities.len(), 2);
            for e in &entities {
                if let Some(r) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) {
                    assert!(!r.is_empty(), "leeg record op een symbool: {r:?}");
                }
            }
            let sbm = entities
                .iter()
                .filter_map(|e| e.common().extended_data.get_record(crate::bridge::XDATA_APP))
                .find(|r| r.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "code=SBM")))
                .expect("symbool met echte waarden verloor zijn record");
            assert!(sbm.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "puntnummer=2")));
        });
    }

    #[test]
    fn import_coded_skips_an_empty_code_with_a_warning() {
        use crate::bridge::replacement_test_host::Drawing;
        let dir = std::env::temp_dir().join(format!("oi-landmeten-171-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let points_file = dir.join("punten.csv");
        let table_file = dir.join("codes.json");
        std::fs::write(&points_file, ",105000,425000,1,123\n2,105010,425005,1,SBM\n").unwrap();
        std::fs::write(&table_file, r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"SBM","soort":"punt","laag":"OI-TEST"}]}"#).unwrap();
        let drawing = std::sync::Arc::new(Drawing::new(ocs_plugin_api::host::codec::CadDocument::new(), false));
        let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 171_002, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let r = crate::bridge::with_command_context(target, None, None, || {
            import_coded(&points_file, &crate::civiel::CivielOptions::default(), Some(CodeOptions { table: Some(table_file.clone()) }))
        });
        let _ = std::fs::remove_dir_all(&dir);
        let msg = r.unwrap();
        assert!(msg.contains("lege code") || msg.contains("empty code"), "geen waarschuwing over de lege code: {msg}");
        let doc = drawing.doc.lock().unwrap();
        let entities: Vec<_> = doc.model_space_entities().collect();
        let inserts: Vec<_> = entities.iter().filter(|e| matches!(e, EntityType::Insert(_))).collect();
        assert_eq!(inserts.len(), 1, "geen of te veel symbolen: {msg}");
        let rec = inserts[0].common().extended_data.get_record(crate::bridge::XDATA_APP).expect("SBM-symbool zonder record");
        assert!(rec.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "code=SBM")));
        assert!(rec.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "puntnummer=2")));
        for e in &entities {
            if let Some(r) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) {
                assert!(!r.is_empty(), "leeg record op een element: {r:?}");
            }
        }
        let points: Vec<_> = entities.iter().filter(|e| matches!(e, EntityType::Point(_))).collect();
        assert_eq!(points.len(), 2, "beide meetpunten precies één keer in de tekening: {msg}");
        let mut per_code: HashMap<String, usize> = HashMap::new();
        for e in &points {
            let code = crate::civiel::data_value(e, "code").unwrap_or_default();
            *per_code.entry(code).or_default() += 1;
        }
        assert_eq!(per_code.get("123"), Some(&1), "punt met code 123 staat niet precies één keer: {per_code:?}");
        assert_eq!(per_code.get("SBM"), Some(&1), "SBM-punt staat niet precies één keer: {per_code:?}");
    }

    #[test]
    fn import_coded_refuses_an_all_empty_code_table_before_writing() {
        use crate::bridge::replacement_test_host::Drawing;
        let dir = std::env::temp_dir().join(format!("oi-landmeten-181-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let points_file = dir.join("punten.csv");
        let table_file = dir.join("codes.json");
        std::fs::write(&points_file, ",105000,425000,1,123\n2,105010,425005,1,SBM\n").unwrap();
        std::fs::write(&table_file, r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"  ","soort":"punt"}]}"#).unwrap();
        let drawing = std::sync::Arc::new(Drawing::new(ocs_plugin_api::host::codec::CadDocument::new(), false));
        let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 181_001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let r = crate::bridge::with_command_context(target, None, None, || {
            import_coded(&points_file, &crate::civiel::CivielOptions::default(), Some(CodeOptions { table: Some(table_file.clone()) }))
        });
        let _ = std::fs::remove_dir_all(&dir);
        let err = r.expect_err("een codetabel met alleen lege codes wordt geweigerd");
        assert!(err.contains("geen codes") || err.contains("no codes"), "fout noemt de lege codetabel niet: {err}");
        let doc = drawing.doc.lock().unwrap();
        let n = doc.model_space_entities().filter(|e| matches!(e, EntityType::Point(_))).count();
        assert_eq!(n, 0, "een geweigerde codetabel liet {n} meetpunt(en) in de tekening staan");
    }
}
