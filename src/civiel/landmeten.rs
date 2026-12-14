//! Survey points (Road "GeoPoints"): point files in, points out, points
//! placed with their ground height. Point codes become linework and symbols:
//! a code table maps each code to an NLCS layer, a symbol block and point or
//! line; line codes with their control codes (begin, end, close, arcs, line
//! numbers) give 3D polylines.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use ocs_plugin_api::host::codec::{entities::TextHorizontalAlignment, CadDocument, EntityType, Handle, Line, Point};

use super::heights::{HeightReference, HeightReferences};
use super::{record, v3, Ctx, Maaiveld, Out};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::lang::tr;
use crate::nlcs::Element;
use crate::object_data::DrawingPoint;

#[derive(Clone, Debug, PartialEq)]
pub struct SurveyPoint {
    pub name: String,
    /// Easting and northing in project coordinates (m).
    pub e: f64,
    pub n: f64,
    pub z: Option<f64>,
    pub code: String,
}

/// Linear survey units. LandXML has its own historical default for an
/// unrecognised unit. A source description must specify a supported one.
pub(crate) fn metres_per_unit(unit: &str) -> Option<f64> {
    Some(match unit.trim().to_ascii_lowercase().as_str() {
        "meter" | "metre" | "m" => 1.0,
        "millimeter" | "millimetre" | "mm" => 0.001,
        "centimeter" | "centimetre" | "cm" => 0.01,
        "decimeter" | "decimetre" | "dm" => 0.1,
        "kilometer" | "kilometre" | "km" => 1000.0,
        "foot" | "internationalfoot" | "ft" => 0.3048,
        "ussurveyfoot" | "us-ft" => 1200.0 / 3937.0,
        _ => return None,
    })
}

impl SurveyPoint {
    fn from_drawing(p: DrawingPoint<'_>, ctx: &Ctx, fallback: impl FnOnce() -> String) -> Self {
        let [e, n] = ctx.from_drawing(p.xy);
        Self { name: p.number.map_or_else(fallback, str::to_owned), e, n, z: p.height_m(ctx.f), code: p.code.unwrap_or_default().into() }
    }
}

/// Column order of a point file: P(unt) N(oord) E(ast/oost) Z D(escription).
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
            Format::Auto => "Automatisch",
            Format::Pnezd => "PNEZD (punt, noord, oost, Z, code)",
            Format::Penzd => "PENZD (punt, X, Y, Z, code)",
            Format::Nezd => "NEZD (noord, oost, Z, code)",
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

    /// The position of the coordinate pair also tells us whether column
    /// one holds a point number, regardless of the name of that column.
    fn from_header(line: &str) -> Option<Self> {
        let names = fields(line);
        let axis = |i: usize| match names.get(i).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("x" | "e" | "east" | "easting" | "oost") => 'x',
            Some("y" | "n" | "north" | "northing" | "noord") => 'y',
            _ => '-',
        };
        match (axis(0), axis(1), axis(2)) {
            // N can abbreviate Number. With both X and Y following it,
            // the complete coordinate pair wins over the prefix N,X.
            ('y', 'x', 'y') if names[0].eq_ignore_ascii_case("n") => Some(Self::Penzd),
            ('x', 'y', _) => Some(Self::Enzd),
            ('y', 'x', _) => Some(Self::Nezd),
            (_, 'x', 'y') => Some(Self::Penzd),
            (_, 'y', 'x') => Some(Self::Pnezd),
            _ => None,
        }
    }
}

/// A number, with a decimal point or comma.
fn num(t: &str) -> Option<f64> {
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    t.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Fields of one line: semicolons (decimal commas), tabs, commas or spaces.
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

/// One line as (name, first coordinate, second, z, code).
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
    /// The order that was used (with Auto: the one detected).
    pub format: Format,
    pub skipped: usize,
}

/// A selected layout takes precedence over a header. With neither, infer
/// the order from the numbers (northings usually exceed eastings in RD).
pub fn parse(text: &str, format: Format) -> Result<Parsed, String> {
    let mut rows = Vec::new();
    let mut skipped = 0;
    // Test for comments without stripping tabs that delimit empty cells.
    let lines = text.trim_start_matches('\u{feff}').lines().filter(|line| {
        let l = line.trim_start();
        !l.is_empty() && !l.starts_with('#') && !l.starts_with("//")
    });
    let format = match format {
        Format::Auto => lines.clone().next().and_then(Format::from_header).unwrap_or(Format::Auto),
        selected => selected,
    };
    // Only scan for evidence of a number column on ambiguous rows. A
    // non-numeric point name or four leading numbers establish PENZD/PNEZD.
    let numbered = std::cell::LazyCell::new(|| {
        lines.clone().map(fields).any(|f| {
            f.len() >= 5 && num(&f[1]).is_some() && num(&f[2]).is_some() && (num(&f[0]).is_none() || num(&f[3]).is_some())
        })
    });
    for f in lines.clone().map(fields) {
        let named = match format {
            Format::Auto => {
                // Three numbers mean XYZ unless a code or another row
                // identifies the layout "number,x,y,,code".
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
        return Err("geen punten gevonden (verwacht: puntnummer, X, Y, Z, code per regel)".into());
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
    Ok(Parsed { points, format: used, skipped })
}

/// The point file text: comma separated, decimal points (Road).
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

pub(crate) fn is_cross(e: &EntityType) -> bool {
    matches!(e, EntityType::Line(_)) && crate::object_data::value(e, MARKER) == Some("cross")
}

/// Survey points in the drawing on OG-HOOGTEPUNT: a point and a cross at
/// the true height (S), number, height and code beside it (T).
pub fn draw(ctx: &Ctx, points: &[SurveyPoint], source: &str, out: &mut Out) -> Result<usize, String> {
    draw_referenced(ctx, points, source, &Default::default(), out)
}

pub(super) fn draw_referenced(
    ctx: &Ctx, points: &[SurveyPoint], source: &str, reference: &super::heights::HeightReference, out: &mut Out,
) -> Result<usize, String> {
    draw_observations(ctx, points.iter().map(|p| (p, &[][..])), source, reference, out)
}

/// The object data of a native survey point: its own fields first, then
/// the provenance of a described delivery.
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

/// All survey imports produce the same native point, symbol and labels.
/// A described delivery can also carry its provenance on each point.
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
        let arm = 0.8 * k;
        for (a, b) in [([at[0] - arm, at[1]], [at[0] + arm, at[1]]), ([at[0], at[1] - arm], [at[0], at[1] + arm])] {
            // A window selection includes the two drawn arms. Their ends
            // are not four more survey observations at the same height.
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

/// Register the drawn points (the first of every three entities: point and
/// two cross lines) in the drawing's object index. Returns their handles.
pub fn index_points(handles: &[Handle], n: usize) -> Vec<Handle> {
    let points: Vec<Handle> = handles.iter().step_by(3).take(n).copied().collect();
    crate::bridge::index_add("punten", "", &points, false);
    points
}

/// Import a point file: parse, draw, one undo step.
pub fn import(path: &std::path::Path, opt: &super::CivielOptions) -> Result<String, String> {
    import_coded(path, opt, None)
}

/// Import a point file; with `codes` the point codes also become linework
/// and symbols. One undo step, the index included; the layer group
/// follows it (#143). Like the other imports, every input is read and
/// checked before the first write (`Out` only buffers, `write_import`
/// writes): a refused code table leaves no points behind (#181).
pub fn import_coded(path: &std::path::Path, opt: &super::CivielOptions, codes: Option<CodeOptions>) -> Result<String, String> {
    import_referenced(path, opt, codes, &Default::default())
}

pub fn import_referenced(
    path: &std::path::Path, opt: &super::CivielOptions, codes: Option<CodeOptions>, reference: &super::heights::HeightReference,
) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse(&text, opt.format)?;
    let table = match &codes {
        Some(c) => Some(CodeTable::load(c.table.as_deref())?),
        None => None,
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = Out::default();
    let n = draw_referenced(&ctx, &parsed.points, &name, reference, &mut out)?;
    let label = format!("Punten {name}");
    let (written, coded) = crate::bridge::with_import_undo(&label, || {
        let handles = out.write_import(&label, "Landmeten")?;
        let points = index_points(&handles, n);
        let coded = match &table {
            Some(table) => format!(" {}", apply_codes_from(&ctx, table, &parsed.points, &name, false, &|i| (reference.clone(), points.get(i).copied()))?),
            None => String::new(),
        };
        Ok((handles.len(), coded))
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
        format!(", {} tot {} m", nap(lo, 2), nap(hi, 2))
    };
    Ok(format!(
        "{n} punten uit {name} ({}{range}){}{} — {written} elementen{}.{coded}",
        parsed.format.short(),
        if reference.known() { format!(" · {}", reference.label()) } else { String::new() },
        if parsed.skipped > 0 { format!(", {} regels overgeslagen", parsed.skipped) } else { String::new() },
        if ctx.site.is_none() { "; zonder projectlocatie: coördinaten zoals ze zijn" } else { "" }
    ))
}

/// The points of the drawing (the selected ones, when there are) as survey
/// points in project coordinates.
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

/// Write the drawing's points to `path`, or beside the drawing.
pub fn export(opt: &super::CivielOptions, path: Option<std::path::PathBuf>) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let doc = super::document(&["punten"], &[])?;
    let sel: HashSet<Handle> = crate::bridge::selection().unwrap_or_default().into_iter().collect();
    let points = collect(&doc, &ctx, &sel);
    if points.is_empty() {
        return Err("geen punten (POINT) in de tekening of de selectie".into());
    }
    let path = path.unwrap_or_else(|| crate::bridge::beside_drawing("punten.csv"));
    let format = if opt.format == Format::Auto { Format::Penzd } else { opt.format };
    let path = crate::output::write(&path, write(&points, format))?;
    super::api::note("punten", points.len());
    super::api::note("bestand", path.to_string_lossy().into_owned());
    Ok(format!("{} punten ({}) opgeslagen in {}.", points.len(), format.short(), path.display()))
}

/// The next free point number in the drawing: one above the highest.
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

/// A point placed by clicking: its ground height from the TIN or AHN.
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

    /// Find the ground before a batch writes its first point. A point
    /// with a typed height must not stay behind when a later one of the
    /// same command has no ground to sample.
    /// The places without a height are sampled first: two surveys that
    /// disagree at any of them stop the command before a point is drawn.
    pub fn prepare(&mut self, places: &[XY]) -> Result<(), String> {
        let doc = super::document(&["tin", "punten"], &[])?;
        let mut ground = Maaiveld::find(&self.ctx, &doc)?;
        for p in places {
            ground.height(*p, self.ctx.f);
        }
        if let Maaiveld::Tin(g) = &mut ground {
            if let Some(why) = g.conflict() {
                return Err(why);
            }
            g.reset();
        }
        self.maaiveld = Some(ground);
        self.next.get_or_insert_with(|| next_number(&doc));
        Ok(())
    }

    /// A point at a drawing position; without a height, the ground's.
    pub fn place_with(&mut self, at: XY, z: Option<f64>, name: Option<String>, code: String) -> Result<String, String> {
        // A typed Z needs no ground (even when there are conflicting
        // terrains). Read the drawing once for a run of clicked points.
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
        // Each point takes the reference of the survey under it alone.
        if let Some(Maaiveld::Tin(g)) = ground.as_deref_mut() {
            g.reset();
        }
        let (height, source, reference) = match ground.as_deref_mut() {
            Some(g) => match g.height(at, self.ctx.f) {
                Some(h) => {
                    g.confirm()?;
                    (Some(h), g.label(), g.reference())
                }
                None => match g {
                    Maaiveld::Tin(t) if t.conflict().is_some() => return Err(t.conflict().unwrap_or_default()),
                    _ => (None, g.error().unwrap_or_else(|| g.label()), HeightReference::default()),
                },
            },
            None => (z, crate::lang::tr("handmatig", "manual").to_owned(), HeightReference::default()),
        };
        let q = self.ctx.from_drawing(at);
        let p = SurveyPoint { name: name.unwrap_or_else(|| next.to_string()), e: q[0], n: q[1], z: height, code };
        let mut out = Out::default();
        // A manual or XY-only point comes from the placement command.
        // Keep translated messages and sample errors out of the DWG.
        let origin = if z.is_none() && height.is_some() { source.as_str() } else { "CIV_POINT" };
        draw_referenced(&self.ctx, std::slice::from_ref(&p), origin, &reference, &mut out)?;
        let handles = out.append(&format!("Punt {}", p.name))?;
        index_points(&handles, 1);
        self.next = Some(next + 1);
        Ok(match height {
            Some(h) => format!("Punt {}: {} m ({source}).", p.name, nap(h, 2)),
            None => format!("Punt {}: geen hoogte op deze plek ({source}).", p.name),
        })
    }
}

// ── Codes: linework and symbols ─────────────────────────────────────────────

/// A message in the interface language (Dutch or English).
macro_rules! t {
    ($nl:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if crate::lang::current() == crate::lang::Lang::Nl { format!($nl $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

/// Control codes after a line code: separate words (`LTRB1 B`, as Dutch field
/// software writes them) or glued on with `scheiding` (`LTRB1/B`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Stuurcodes {
    /// Begin a string; an open string of the same code and number ends first.
    #[serde(default)]
    pub begin: Vec<String>,
    /// This point ends the string.
    #[serde(default)]
    pub einde: Vec<String>,
    /// This point ends the string and closes it to its first point.
    #[serde(default)]
    pub sluiten: Vec<String>,
    /// Continue (what a line code does anyway).
    #[serde(default)]
    pub vervolg: Vec<String>,
    /// Begin an arc here: through the next two points, or up to `einde_boog`.
    #[serde(default)]
    pub boog: Vec<String>,
    #[serde(default)]
    pub einde_boog: Vec<String>,
    /// A point on an arc through its neighbours.
    #[serde(default)]
    pub boogpunt: Vec<String>,
    #[serde(default)]
    pub scheiding: String,
    /// Digits right after a code are a line number: LTRB1 and LTRB2 are two strings.
    #[serde(default = "yes")]
    pub lijnnummers: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CodeDef {
    pub code: String,
    /// "punt" (a symbol), "lijn" (a 3D polyline), "tekst" (its parameters as
    /// a text) or "negeren" (a sighting point and the like).
    pub soort: String,
    #[serde(default)]
    pub omschrijving: String,
    /// NLCS hoofdgroep and object, "VH KANTOPSLUITING_TROTTOIRBAND".
    #[serde(default)]
    pub nlcs: Option<String>,
    /// A plain layer name instead of an NLCS object.
    #[serde(default)]
    pub laag: Option<String>,
    /// Symbol block (point codes): boom, put, kolk, lichtmast, paal, bord,
    /// brandkraan, afsluiter, kast, verkeerslicht, waterpeil, kruis, cirkel,
    /// vierkant, driehoek.
    #[serde(default)]
    pub symbool: Option<String>,
    /// Names of the parameters after the code ("SBM Eik 70": soort, diameter).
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
    /// Where the table came from (not in the file).
    #[serde(skip)]
    pub bron: String,
    /// Warnings about definitions skipped on read (an empty code), reported
    /// with the command's result.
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

/// One point's code read against the table.
#[derive(Clone, Debug, PartialEq)]
pub struct Coded {
    /// Index into `CodeTable::codes`.
    pub def: usize,
    /// The line number ("" without one).
    pub line: String,
    pub controls: Vec<Control>,
    /// The other words: attributes, a text.
    pub params: Vec<String>,
}

/// Where code tables are read from: an explicit file, else the user copy.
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
        // An empty code matches every line number in `read` (`starts_with("")`),
        // which puts an empty record on a symbol and makes the DWG unreadable
        // (#155): skip it with a warning instead of refusing the whole table,
        // which would stop an import after the points are already written.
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

    /// The user copy: `<config>/OpenCADStudio/open-infra/landmeten/codes.json`.
    pub fn user_path() -> std::path::PathBuf {
        crate::gis::servers::config_dir().join("landmeten").join("codes.json")
    }

    /// `path`, else the user copy; the first time the built-in table is
    /// written there to be edited.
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

    /// The code of a point description: the first word is the code (with
    /// its line number and glued control codes), the others are control codes
    /// or parameters. A code that is not in the table gives `None`.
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
                // The longest code with only digits after it: LTR131 is LTR13, line 1.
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

/// How a vertex of a figure joins its neighbours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcMark {
    None,
    Begin,
    End,
    On,
}

#[derive(Clone, Debug)]
pub struct Figure {
    pub def: usize,
    pub line: String,
    /// Positions (easting, northing, height in m) and arc marks.
    pub nodes: Vec<([f64; 3], ArcMark)>,
    /// Survey indices in measuring order. Point numbers can repeat.
    indices: Vec<usize>,
    pub names: Vec<String>,
    pub closed: bool,
}

/// What the codes of a series of points make.
#[derive(Clone, Debug, Default)]
pub struct Linework {
    pub figures: Vec<Figure>,
    /// (code, point index, parameters).
    pub symbols: Vec<(usize, usize, Vec<String>)>,
    pub texts: Vec<(usize, usize, Vec<String>)>,
    /// Codes not in the table, with how often they occur.
    pub unknown: std::collections::BTreeMap<String, usize>,
    /// Line strings of a single point (left out).
    pub single: usize,
}

/// The figures and symbols of points in measuring order: a line code
/// continues the open string of its code and line number, or starts one.
pub fn linework(table: &CodeTable, points: &[SurveyPoint]) -> Linework {
    let mut lw = Linework::default();
    let mut open: HashMap<(usize, String), usize> = HashMap::new();
    let mut done: Vec<bool> = Vec::new();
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
                if has(Control::Begin) {
                    open.remove(&key);
                }
                let f = match open.get(&key) {
                    Some(&f) => f,
                    None => {
                        lw.figures.push(Figure { def: c.def, line: c.line.clone(), nodes: Vec::new(), indices: Vec::new(), names: Vec::new(), closed: false });
                        done.push(false);
                        open.insert(key.clone(), lw.figures.len() - 1);
                        lw.figures.len() - 1
                    }
                };
                let mark = if has(Control::ArcBegin) {
                    ArcMark::Begin
                } else if has(Control::ArcEnd) {
                    ArcMark::End
                } else if has(Control::ArcPoint) {
                    ArcMark::On
                } else {
                    ArcMark::None
                };
                let fig = &mut lw.figures[f];
                fig.indices.push(i);
                // The arc construction needs XY even for plan-only lines.
                // The original observations decide whether Z may be used.
                fig.nodes.push(([p.e, p.n, p.z.unwrap_or(0.0)], mark));
                fig.names.push(p.name.clone());
                if has(Control::Close) {
                    fig.closed = true;
                    open.remove(&key);
                } else if has(Control::End) {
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

/// Points on the circle through `a`, `b`, `c` (plan), from just after `a`
/// to `c`, through `b`; heights linear along each half. Straight when the
/// three lie on a line.
pub fn arc3(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Vec<[f64; 3]> {
    let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let span = (c[0] - a[0]).hypot(c[1] - a[1]).max(1e-9);
    if cross.abs() < 1e-6 * span * span {
        return vec![b, c];
    }
    // Circumcentre.
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    let sq = |p: [f64; 3]| p[0] * p[0] + p[1] * p[1];
    let ux = (sq(a) * (b[1] - c[1]) + sq(b) * (c[1] - a[1]) + sq(c) * (a[1] - b[1])) / d;
    let uy = (sq(a) * (c[0] - b[0]) + sq(b) * (a[0] - c[0]) + sq(c) * (b[0] - a[0])) / d;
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
        // Chords of at most 5° and at most 0.5 m.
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
    /// The vertices with arcs made into short chords.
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
                    // To the closing EC, or through the next two points.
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
                    // The last point may begin the next arc.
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

/// The layer of a code: its NLCS object, or its plain layer.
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

/// Symbol shapes in paper millimetres around the insertion point.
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
        // A crown with the trunk as a dot.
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

/// The shape of an Open Infra survey symbol block (`OI_SYMBOOL_<shape>`,
/// in paper millimetres), lowercase; `None` for another block.
pub fn survey_block_shape(block: &str) -> Option<String> {
    let shape = block.get(..11).filter(|p| p.eq_ignore_ascii_case("OI_SYMBOOL_")).and(block.get(11..))?.to_ascii_lowercase();
    SYMBOLS.contains(&shape.as_str()).then_some(shape)
}

/// The block of a symbol, defined in the drawing when it lacks it (layer 0,
/// ByBlock, in paper millimetres: inserts scale it to the drawing scale).
/// It asks the drawing every time: an undo can take a block away while the
/// plugin stays loaded, so a caller keeps what it learnt for one operation
/// only.
pub(crate) fn ensure_symbol(name: &str) -> Result<String, String> {
    use ocs_plugin_api::host::codec::{Circle, Color, LineWeight, LwPolyline, Vector2, Vector3};
    use ocs_plugin_api::host::TableOperation;
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    let shape = if SYMBOLS.contains(&name.to_ascii_lowercase().as_str()) { name.to_ascii_lowercase() } else { "cirkel".into() };
    let block = format!("OI_SYMBOOL_{}", shape.to_ascii_uppercase());
    let t = crate::bridge::target().ok_or_else(|| crate::lang::tr("geen tekening actief", "no drawing active").to_string())?;
    let table = |op: TableOperation| -> Result<(), String> {
        match t.sender.request(PluginRequest::TableOperation { operation: op }) {
            Ok(PluginResponse::TableResult(Ok(_))) => Ok(()),
            Ok(PluginResponse::TableResult(Err(e))) | Ok(PluginResponse::Error(e)) => Err(e),
            Ok(other) => Err(format!("{other:?}")),
            Err(e) => Err(e.to_string()),
        }
    };
    // Only asked: a block the drawing has keeps its settings (description,
    // explodability, scaling) as the user left them.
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
        // A new block explodes already.
        table(TableOperation::BlockModify { name: block.clone(), description: None, explodable: None, scale_uniformly: Some(true) })?;
    }
    Ok(block)
}

/// Counts of what the codes drew.
#[derive(Debug, Default)]
pub struct CodeCounts {
    pub lines: usize,
    pub planar: usize,
    pub symbols: usize,
    pub texts: usize,
}

/// The linework, symbols and texts of `lw` into `out`.
pub fn draw_codes(ctx: &Ctx, table: &CodeTable, lw: &Linework, points: &[SurveyPoint], source: &str, out: &mut Out) -> Result<CodeCounts, String> {
    draw_codes_from(ctx, table, lw, points, source, out, &|_| (HeightReference::default(), None))
}

/// The reference of the point at an index, and its handle once it is in
/// the drawing.
type Observation<'a> = dyn Fn(usize) -> (HeightReference, Option<Handle>) + 'a;

fn draw_codes_from(
    ctx: &Ctx, table: &CodeTable, lw: &Linework, points: &[SurveyPoint], source: &str, out: &mut Out,
    observation: &Observation,
) -> Result<CodeCounts, String> {
    use ocs_plugin_api::host::codec::entities::{Insert, Polyline3D};
    let f = ctx.f;
    let mut n = CodeCounts::default();
    // The symbol blocks this operation has made sure of.
    let mut blocks: HashMap<String, String> = HashMap::new();
    for fig in &lw.figures {
        let def = &table.codes[fig.def];
        let spec = code_layer(ctx, def, Element::G)?;
        let pts = fig.points();
        let mut pairs = vec![("code", def.code.clone()), ("omschrijving", def.omschrijving.clone()), ("punten", fig.names.join(";"))];
        if !fig.line.is_empty() {
            pairs.push(("lijnnummer", fig.line.clone()));
        }
        if !source.is_empty() {
            pairs.push(("bron", source.to_string()));
        }
        // `bron` is what the user reads. A correction of the points finds
        // the line by their handles, when the list fits in the record.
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
            // A 3D polyline cannot express a missing height. Preserve the
            // whole plan (including closure and arcs) as a 2D entity. Its
            // measured POINTs still supply the terrain's real elevations.
            n.planar += 1;
            let xy: Vec<_> = pts.iter().map(|p| ctx.to_drawing([p[0], p[1]])).collect();
            crate::emit::polyline(&xy, fig.closed, !fig.closed, &spec.name, ctx.k, None)
        };
        let c = e.common_mut();
        c.layer = spec.name.clone();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        c.extended_data.add_record(record(&pairs));
        out.put(&spec, [e]);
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
        let symbol = def.symbool.as_deref().unwrap_or("cirkel");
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
        // Only a record with values: an empty one makes the DWG unreadable (#155).
        let d = record(&pairs);
        if !d.is_empty() {
            c.extended_data.add_record(d);
        }
        out.put(&spec, [e]);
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
        let mut t = ctx.text(at, &params.join(" "), 1.8, 0.0, &spec, Some(&d));
        if let EntityType::Text(tx) = &mut t {
            tx.horizontal_alignment = TextHorizontalAlignment::Left;
        }
        out.put(&spec, [t]);
        n.texts += 1;
    }
    Ok(n)
}

/// Linework and symbols from the codes of `points` (measuring order), one
/// undo step with their symbol blocks and the drawing's index ("codes"), so
/// `CIV_CODES_APPLY` can replace them, and their layer group (#143).
/// `replace` removes the earlier code output once the new is in, with the
/// checks of `GIS_IMPORT_REMOVE` ([`crate::bridge::remove_recorded`]): what
/// changed since (a kerb line someone joined work onto) stays and leaves
/// the index; output from before #143 is replaced as before; what is on a
/// locked layer stays, as before #143, and stays in the index, to be
/// replaced once the layer is open (review round 5 of #149).
pub fn apply_codes(ctx: &Ctx, table: &CodeTable, points: &[SurveyPoint], source: &str, replace: bool) -> Result<String, String> {
    apply_codes_from(ctx, table, points, source, replace, &|_| (HeightReference::default(), None))
}

fn apply_codes_from(
    ctx: &Ctx, table: &CodeTable, points: &[SurveyPoint], source: &str, replace: bool,
    observation: &Observation,
) -> Result<String, String> {
    let lw = linework(table, points);
    let label = format!("Codes {source}");
    let (n, replaced) = crate::bridge::with_import_undo(&label, || {
        let mut out = Out::default();
        let n = draw_codes_from(ctx, table, &lw, points, source, &mut out, observation)?;
        let old: Vec<Handle> = if replace {
            crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "codes").flat_map(|(_, _, h)| h).collect()
        } else {
            Vec::new()
        };
        let mut index = if out.is_empty() { Vec::new() } else { out.write_from(&label, "Landmeten")? };
        let replaced = if replace { crate::bridge::remove_recorded(&label, &old) } else { Ok(crate::bridge::Replaced::default()) };
        match &replaced {
            Ok(replaced) => index.extend(&replaced.kept),
            // Nothing was removed: the index holds the old and the new.
            Err(_) => index.extend(&old),
        }
        crate::bridge::index_add("codes", "", &index, replace);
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

/// `CIV_CODES_APPLY`: the codes of the points in the drawing (the
/// selected ones, when there are) again, in the order they were made. With
/// all points the earlier code output is replaced.
pub fn apply_in_drawing(opt: &super::CivielOptions, codes: CodeOptions) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let table = CodeTable::load(codes.table.as_deref())?;
    let doc = super::document(&["punten"], &[])?;
    let sel: HashSet<Handle> = crate::bridge::selection().unwrap_or_default().into_iter().collect();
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
    // Handles grow as points are added: this is the measuring order.
    found.sort_by_key(|(e, _)| u64::from(e.common().handle));
    let (entities, points): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    super::api::note("punten", points.len());
    apply_codes_from(&ctx, &table, &points, &t!("{} punten", "{} points", points.len()), sel.is_empty(),
        &|i| (HeightReference::from_object(entities[i]), Some(entities[i].common().handle)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A coded survey: its points, and the kerb line and tree its codes
    /// draw, all in layer group Landmeten (#143).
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

    /// A coded survey is one undo step, its index and its layer group
    /// included; the group changes once (#143).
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

    /// A symbol block a user changed keeps those settings on a next import;
    /// a coded survey undone whole takes its new symbol blocks with it, and a
    /// next import makes them again, so its symbols show (#143).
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
            // A user's own description, and not explodable.
            drawing.blocks.lock().unwrap().insert("OI_SYMBOOL_BOOM".into(), ("Mijn boom".into(), false));
            import();
            assert_eq!(drawing.blocks.lock().unwrap()["OI_SYMBOOL_BOOM"], ("Mijn boom".to_string(), false), "the user's settings");
            // Ctrl+Z of the import: its block definition goes with it.
            drawing.blocks.lock().unwrap().clear();
            import();
            let _ = std::fs::remove_file(&file);
            assert!(drawing.blocks.lock().unwrap().contains_key("OI_SYMBOOL_BOOM"), "a tree insert without its block");
        });
    }

    /// Review round 5 of #149, item 2: applying codes again with the
    /// survey's layers locked leaves the old linework on them, as before
    /// #143, and keeps it in the index; the layers stay locked. Once they
    /// are open, applying the codes once more replaces the old and the
    /// earlier new linework (#143).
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
                // The import records lose what was replaced; the middle one
                // drew only code output and is gone.
                assert_eq!(imports.len(), 2);
                assert!(imports.iter().flat_map(|import| import.handles()).all(|h| doc.get_entity(h).is_some()));
            });
            let _ = std::fs::remove_file(&file);
        });
    }

    /// Applying codes again while OCS refuses to remove an old line: the
    /// line stays and stays in the index with the new linework, so applying
    /// the codes once more replaces both (#143).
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

    /// Review round 5 of #149, item 2: a kerb line someone joined work onto
    /// (a native JOIN keeps its handle) stays when the codes are applied
    /// again, also with its layer locked, and leaves the index: it is no
    /// longer the codes' output. The layer stays locked.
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
                        // JOIN: the kerb line in place, with a hand-drawn extension.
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

    /// Review round 1 of #205, item 1: a drawing from before #143 has its
    /// code output in the index but in no import record. Applying the codes
    /// again replaces it, as before #143, instead of drawing a second set.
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
                // A drawing saved before #143: no import records.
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

    /// Review round 1 of #205, item 4: a survey removed with
    /// `GIS_IMPORT_REMOVE` leaves the index; applying the codes of another
    /// survey then says nothing of it. A kerb line of it someone joined
    /// work onto stayed at the removal, and stays now too.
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

    /// Applying codes again (`CIV_CODES_APPLY`) is one undo step with its
    /// removal, index and layer group (#143).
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
        // Dutch: semicolons and decimal commas, X before Y.
        let p = parse("puntnr;X;Y;Z;code\n1;105000,12;425000,34;1,23;put\n2;105010,00;425005,00;-0,50;boom eik\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Penzd);
        assert_eq!(p.points[0], SurveyPoint { name: "1".into(), e: 105000.12, n: 425000.34, z: Some(1.23), code: "put".into() });
        assert_eq!(p.points[1].code, "boom eik");
        assert_eq!(p.skipped, 1);
        // Road: PNEZD with commas.
        let p = parse("P1,425000.5,105000.25,2.0,TOP\nP2,425010,105020,2.5,TOP\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Pnezd);
        assert_eq!((p.points[0].e, p.points[0].n), (105000.25, 425000.5));
        // Spaces, no names, no code.
        let p = parse("105000 425000 1.5\n105001 425001 1.6\n", Format::Auto).unwrap();
        assert_eq!(p.format, Format::Enzd);
        assert_eq!(p.points[1].name, "2");
        // No height.
        let p = parse("A 105000 425000\n", Format::Penzd).unwrap();
        assert_eq!(p.points[0].z, None);
        // Round trip.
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
        // A code that ends in digits wins over a shorter code with a number.
        let c = t.read("LTR131").unwrap();
        assert_eq!((t.codes[c.def].code.as_str(), c.line.as_str()), ("LTR13", "1"));
        let c = t.read("LTR13").unwrap();
        assert_eq!((t.codes[c.def].code.as_str(), c.line.as_str()), ("LTR13", ""));
        // Glued control code, lower case.
        let c = t.read("ltrb2/cls").unwrap();
        assert_eq!((c.line.as_str(), c.controls.clone()), ("2", vec![Control::Close]));
        // Parameters of a point code.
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
            // A new string of line 1 after its end.
            sp("7", 50.0, 0.0, "LTRB1"),
            sp("8", 60.0, 0.0, "LTRB1"),
            // A closed building outline.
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
        // B on an open string starts a new one.
        let lw = linework(&t, &[sp("1", 0.0, 0.0, "LKAS"), sp("2", 1.0, 0.0, "LKAS"), sp("3", 5.0, 0.0, "LKAS B"), sp("4", 6.0, 0.0, "LKAS")]);
        assert_eq!(lw.figures.len(), 2);
    }

    #[test]
    fn arcs_pass_through_their_points() {
        // Three points on a circle of radius 10 around the origin.
        let (a, b, c) = ([10.0, 0.0, 0.0], [0.0, 10.0, 1.0], [-10.0, 0.0, 2.0]);
        let pts = arc3(a, b, c);
        assert!(pts.contains(&b) && pts.last() == Some(&c));
        for p in &pts {
            assert!((p[0].hypot(p[1]) - 10.0).abs() < 1e-9, "{p:?}");
            assert!(p[1] >= -1e-9, "the arc runs over the top: {p:?}");
        }
        // Straight when the three lie on a line.
        assert_eq!(arc3([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]).len(), 2);
        // In a figure: BC makes the next two points an arc; EC ends a longer one.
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
        // OC: a single point on an arc between its neighbours.
        let lw = linework(&t, &[ring("LKAS", 0), ring("LKAS OC", 2), ring("LKAS", 4)]);
        assert!(lw.figures[0].points().iter().all(|q| (q[0].hypot(q[1]) - 10.0).abs() < 1e-9));
    }

    /// A code table with an empty code skips that definition: `123` would
    /// read as a line number behind the empty code (`starts_with("")`) and
    /// put an empty OPENINFRA record on a symbol, which makes the DWG
    /// unreadable (#155, #153). The valid codes still load, so an import
    /// does not stop halfway after the points are already written.
    #[test]
    fn a_code_table_skips_an_empty_code() {
        let with_empty = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"SBM","soort":"punt"}]}"#;
        let t = CodeTable::parse(with_empty, "test").unwrap();
        assert_eq!(t.codes.len(), 1);
        assert_eq!(t.codes[0].code, "SBM");
        // Only empty codes: still refused, there is nothing to process.
        let only_empty = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"}]}"#;
        assert!(CodeTable::parse(only_empty, "test").is_err());
        let ok = r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"SBM","soort":"punt"}]}"#;
        assert!(CodeTable::parse(ok, "test").is_ok());
    }

    /// `CIV_POINTS_IMPORT CODES=JA` with a PENZD line `,105000,425000,1,123`
    /// (empty point number): its symbol gets no empty record, while a symbol
    /// with real values keeps its record (#155, knownbug 171).
    #[test]
    fn a_symbol_gets_a_record_only_when_it_has_values() {
        use crate::bridge::replacement_test_host::Drawing;
        // A drawing of its own, so no other test's drawing answers.
        let drawing = std::sync::Arc::new(Drawing::new(ocs_plugin_api::host::codec::CadDocument::new(), false));
        let target = crate::bridge::Target { sender: drawing, tab_id: 171_001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        crate::bridge::with_command_context(target, None, None, || {
            let ctx = Ctx::new(&crate::civiel::CivielOptions::default()).unwrap();
            // Built directly: `CodeTable::parse` would skip the empty code.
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
            let def = |code: &str| CodeDef { code: code.into(), soort: "punt".into(), omschrijving: String::new(), nlcs: None, laag: Some("OI-TEST".into()), symbool: None, attributen: Vec::new() };
            let table = CodeTable { versie: 1, toelichting: String::new(), stuurcodes, codes: vec![def(""), def("SBM")], bron: "test".into(), waarschuwingen: Vec::new() };
            let points = vec![
                SurveyPoint { name: "".into(), e: 105000.0, n: 425000.0, z: Some(1.0), code: "123".into() },
                SurveyPoint { name: "2".into(), e: 105010.0, n: 425005.0, z: Some(1.0), code: "SBM".into() },
            ];
            let lw = linework(&table, &points);
            let mut out = Out::default();
            draw_codes(&ctx, &table, &lw, &points, "test", &mut out).unwrap();
            let entities: Vec<&EntityType> = out.layers.iter().flat_map(|(_, es)| es.iter()).collect();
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

    /// `CIV_POINTS_IMPORT CODES=JA` with a PENZD file and a code table with an
    /// empty code next to `SBM`: the import does not stop, the SBM symbol is
    /// drawn with its record, no empty record is written, both survey points
    /// stand in the drawing exactly once (also the one with code `123`), and
    /// the result warns about the skipped empty code (#155, knownbug 171,
    /// fixronde 1; #182).
    #[test]
    fn import_coded_skips_an_empty_code_with_a_warning() {
        use crate::bridge::replacement_test_host::Drawing;
        let dir = std::env::temp_dir().join(format!("oi-landmeten-171-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let points_file = dir.join("punten.csv");
        let table_file = dir.join("codes.json");
        // PENZD: `,105000,425000,1,123` has an empty point number and code `123`.
        std::fs::write(&points_file, ",105000,425000,1,123\n2,105010,425005,1,SBM\n").unwrap();
        std::fs::write(&table_file, r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"SBM","soort":"punt","laag":"OI-TEST"}]}"#).unwrap();
        // A drawing of its own, so no other test's drawing answers.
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
        // The SBM symbol is there with its values; the `123` point gets no
        // symbol (its would-be empty code is skipped, `123` is unknown).
        let inserts: Vec<_> = entities.iter().filter(|e| matches!(e, EntityType::Insert(_))).collect();
        assert_eq!(inserts.len(), 1, "geen of te veel symbolen: {msg}");
        let rec = inserts[0].common().extended_data.get_record(crate::bridge::XDATA_APP).expect("SBM-symbool zonder record");
        assert!(rec.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "code=SBM")));
        assert!(rec.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "puntnummer=2")));
        // No empty OPENINFRA record anywhere.
        for e in &entities {
            if let Some(r) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) {
                assert!(!r.is_empty(), "leeg record op een element: {r:?}");
            }
        }
        // Both survey points stand exactly once, also the point with code
        // `123` (#182).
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

    /// `CIV_POINTS_IMPORT CODES=JA` with a code table that has only empty
    /// codes: the table is loaded and checked before the first write, so the
    /// import refuses it and leaves no points in the drawing (#181).
    #[test]
    fn import_coded_refuses_an_all_empty_code_table_before_writing() {
        use crate::bridge::replacement_test_host::Drawing;
        let dir = std::env::temp_dir().join(format!("oi-landmeten-181-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let points_file = dir.join("punten.csv");
        let table_file = dir.join("codes.json");
        // PENZD: two points, codes `123` and `SBM`.
        std::fs::write(&points_file, ",105000,425000,1,123\n2,105010,425005,1,SBM\n").unwrap();
        // Only empty codes: `parse` refuses the table.
        std::fs::write(&table_file, r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"","soort":"punt"},{"code":"  ","soort":"punt"}]}"#).unwrap();
        // A drawing of its own, so no other test's drawing answers.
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
