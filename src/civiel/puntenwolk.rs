macro_rules! trf {
    ($nl:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if crate::lang::current() == crate::lang::Lang::Nl { format!($nl $(, $a)*) } else { format!($en $(, $a)*) }
    };
}
pub(crate) use trf;

mod boundary;
pub mod dunnen;
pub mod grondfilter;
mod water;

use std::cell::{Cell, OnceCell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use ocs_plugin_api::host::codec::{EntityType, Handle};

use self::boundary::{Boundary, Cut};
use self::dunnen::{CellGrid, P3};
use self::grondfilter::Smrf;
use super::api::{self, Args};
use super::{terrein, CivielOptions, Ctx, Out};
use crate::bridge;
use crate::gis::crs::{self, XY};
use crate::gis::ground_claim::{GroundClaim, GROUND_CLASSES};
use crate::gis::pointcloud::{self, AskedEdition, Edition, Editions, Pass, Sample, TileAnswers};
use crate::gis::site::Site;
use crate::hoogte::nap;
use crate::lang::{grouped, tr};

#[derive(Clone, Debug, PartialEq)]
pub enum Invoer {
    Ahn(AskedEdition),
    Bestand(PathBuf),
}

impl Invoer {
    pub fn from_args(args: &Args) -> Result<Invoer, String> {
        if let Some(b) = args.str("BESTAND") {
            return Invoer::file(b);
        }
        AskedEdition::named(args.str("EDITIE")).map(Invoer::Ahn)
    }

    pub fn refuse_an_unused_edition(command: &str, args: &Args, points: Option<&Invoer>) -> Result<(), String> {
        if args.str("EDITIE").is_none() {
            return Ok(());
        }
        let works = match points {
            Some(Invoer::Ahn(_)) => return Ok(()),
            Some(Invoer::Bestand(_)) => {
                let works = args.line_with(command, &[], &["EDITIE"]);
                return Err(trf!(
                    "EDITIE kiest een AHN-puntenwolk, en deze opdracht leest de punten uit een eigen bestand. Er is niets getekend. Geef: {works}",
                    "EDITIE chooses an AHN point cloud, and this command reads the points from a file of your own. Nothing was drawn. Enter: {works}"
                ));
            }
            None => {
                let mut cloud = args.clone();
                cloud.words.clear();
                let unknown = AskedEdition::named(args.str("EDITIE")).is_err().then_some("EDITIE");
                cloud.line_with(command, &[("BRON", "PUNTENWOLK")], &["BESTAND", "LAAG", "ROLLEN", "CODETABEL"].into_iter().chain(unknown).collect::<Vec<_>>())
            }
        };
        Err(trf!(
            "EDITIE kiest een AHN-puntenwolk, en deze opdracht gebruikt die niet. Er is niets getekend. Geef: {works}",
            "EDITIE chooses an AHN point cloud, and this command does not use one. Nothing was drawn. Enter: {works}"
        ))
    }

    pub fn file(p: &str) -> Result<Invoer, String> {
        let path = PathBuf::from(p.trim().trim_matches('"'));
        if !path.exists() {
            return Err(trf!("bestand {} bestaat niet", "file {} does not exist", path.display()));
        }
        if !pointcloud::is_point_file(&path) {
            return Err(trf!("{}: geen puntenwolk (LAS, LAZ, E57, PLY, PTS, XYZ)", "{}: not a point cloud (LAS, LAZ, E57, PLY, PTS, XYZ)", path.display()));
        }
        Ok(Invoer::Bestand(path))
    }

    pub fn group(&self) -> String {
        match self {
            Invoer::Ahn(_) => "AHN".into(),
            Invoer::Bestand(p) => crate::bridge::file_source(p),
        }
    }

}

#[derive(Clone, Debug, PartialEq)]
pub enum Klassen {
    Default,
    Lijst(Vec<u8>),
    Auto,
}

impl Klassen {
    pub fn from_args(args: &Args) -> Result<Klassen, String> {
        match args.str("KLASSEN") {
            None => Ok(Klassen::Default),
            Some(v) if v.eq_ignore_ascii_case("AUTO") || v.eq_ignore_ascii_case("FILTER") => Ok(Klassen::Auto),
            Some(v) => {
                let l: Result<Vec<u8>, _> = v.split([';', ',']).filter(|t| !t.trim().is_empty()).map(|t| t.trim().parse::<u8>()).collect();
                match l {
                    Ok(l) if !l.is_empty() => Ok(Klassen::Lijst(l)),
                    _ => Err(tr("KLASSEN: ASPRS-klassen als 2;9, of AUTO (grondfilter)", "KLASSEN: ASPRS classes such as 2;9, or AUTO (ground filter)").into()),
                }
            }
        }
    }

    fn wanted(&self, c: Option<u8>) -> bool {
        match self {
            Klassen::Auto => true,
            Klassen::Default => c.is_some_and(|c| GROUND_CLASSES.contains(&c)),
            Klassen::Lijst(l) => c.is_some_and(|c| l.contains(&c)),
        }
    }

    fn filter(&self, ground_class_points: u64) -> bool {
        match self {
            Klassen::Auto => true,
            Klassen::Default => ground_class_points == 0,
            Klassen::Lijst(_) => false,
        }
    }

    fn claim(&self, filtered: bool) -> GroundClaim {
        match self {
            Klassen::Lijst(l) if !filtered => GroundClaim::of_classes(l),
            _ => GroundClaim::Ground,
        }
    }

    fn points(&self, filtered: bool) -> String {
        match self.claim(filtered) {
            GroundClaim::Ground => tr("grondpunten", "ground points").into(),
            _ => trf!("punten uit {}", "points of {}", self.label()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Klassen::Auto => tr("grondfilter", "ground filter").into(),
            Klassen::Default => Klassen::Lijst(GROUND_CLASSES.to_vec()).label(),
            Klassen::Lijst(l) => trf!("klassen {}", "classes {}", l.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(";")),
        }
    }
}

#[derive(Default)]
pub struct ClassCounts(BTreeMap<Option<u8>, u64>);

impl ClassCounts {
    pub fn total(&self) -> u64 { self.0.values().sum() }

    pub fn numbered(&self) -> impl Iterator<Item = (u8, u64)> + '_ {
        self.0.iter().filter_map(|(&class, &n)| Some((class?, n)))
    }

    fn report(&self, classes: &Klassen) -> String {
        let Klassen::Lijst(wanted) = classes else { return String::new() };
        let mut counts = self.0.clone();
        for class in wanted {
            counts.entry(Some(*class)).or_default();
        }
        let missing: Vec<_> = counts.iter().filter_map(|(c, n)| c.filter(|_| *n == 0).map(|id| id.to_string())).collect();
        let list = counts.iter().map(|(class, n)| {
            let name = class.map_or_else(|| tr("zonder klasse", "unclassified").to_string(), |id| id.to_string());
            format!("{name} ({n})")
        }).collect::<Vec<_>>().join(", ");
        let mut said = trf!(" Gelezen punten per klasse: {}.", " Points read by class: {}.", list);
        if !missing.is_empty() {
            said.push_str(&trf!(" Geen punten van klasse {} in dit gebied.", " No points of class {} in this area.", missing.join(", ")));
        }
        said
    }
}

fn smrf_args(args: &Args) -> Result<Smrf, String> {
    let mut s = TinVraag::default().smrf;
    if let Some(h) = args.f64("HELLING")? {
        s.slope = h.clamp(0.01, 5.0);
    }
    if let Some(w) = args.f64("VENSTER")? {
        s.window = w.clamp(2.0, 200.0);
    }
    Ok(s)
}

fn noise(c: Option<u8>) -> bool {
    matches!(c, Some(7) | Some(18))
}

pub struct Bron {
    pub invoer: Invoer,
    crs: String,
    crs_from: &'static str,
    site: Option<Site>,
    f: f64,
    to_site: Option<crs::Transformer>,
    from_site: OnceCell<Option<crs::Transformer>>,
    height_unit: crs::HeightUnit,
    copc: bool,
    answers: RefCell<TileAnswers>,
    beyond: RefCell<TileAnswers>,
    left_out: Cell<&'static str>,
    read: RefCell<Editions>,
    used: RefCell<Editions>,
}

impl Bron {
    pub fn open(ctx: &Ctx, invoer: &Invoer) -> Result<Bron, String> {
        match invoer {
            Invoer::Ahn(_) => {
                let site = ctx.site.clone().ok_or(tr("stel eerst de projectlocatie in (GIS → Locatie): de AHN-puntenwolk hangt eraan", "set the project location first (GIS → Location): the AHN point cloud depends on it"))?;
                if !crs::in_netherlands(site.lon, site.lat) {
                    return Err(tr("de AHN-puntenwolk is alleen beschikbaar in Nederland; geef BESTAND=<las/laz/e57/ply/pts/xyz>", "the AHN point cloud covers the Netherlands only; give BESTAND=<las/laz/e57/ply/pts/xyz>").into());
                }
                let to = transformer("EPSG:28992", &site.crs)?;
                Ok(Bron { invoer: invoer.clone(), crs: "EPSG:28992".into(), crs_from: "AHN", site: Some(site), f: ctx.f, to_site: to, from_site: OnceCell::new(), height_unit: crs::HeightUnit::METRE, copc: true, answers: RefCell::default(), beyond: RefCell::default(), left_out: Cell::default(), read: RefCell::default(), used: RefCell::default() })
            }
            Invoer::Bestand(path) => {
                let copc = pointcloud::is_copc(path);
                let given = ctx.given_system()?;
                match &ctx.site {
                    Some(site) => {
                        let (crs, from) = crate::gis::rasterbestand::point_file_crs(site, path, given, ctx.opt.typed.as_deref())?;
                        let to = transformer(&crs, &site.crs)?;
                        let height_unit = pointcloud::height_unit(path, Some(site), &crs);
                        Ok(Bron { invoer: invoer.clone(), crs, crs_from: from, site: Some(site.clone()), f: ctx.f, to_site: to, from_site: OnceCell::new(), height_unit, copc, answers: RefCell::default(), beyond: RefCell::default(), left_out: Cell::default(), read: RefCell::default(), used: RefCell::default() })
                    }
                    None => {
                        let (crs, crs_from) = crate::gis::rasterbestand::declared_point_crs(path, None, "").ok().flatten().unwrap_or_default();
                        let height_unit = pointcloud::height_unit(path, None, &crs);
                        Ok(Bron { invoer: invoer.clone(), crs, crs_from, site: None, f: ctx.f, to_site: None, from_site: OnceCell::new(), height_unit, copc, answers: RefCell::default(), beyond: RefCell::default(), left_out: Cell::default(), read: RefCell::default(), used: RefCell::default() })
                    }
                }
            }
        }
    }

    pub fn indexed(&self) -> bool {
        self.copc
    }

    fn drawing_units_per_unit_without_a_site(&self) -> f64 { crs::plane_unit_in_metres(&self.crs) * self.f }

    fn placing(&self) -> impl Fn([f64; 3]) -> Option<P3> + '_ {
        let place = self.site.as_ref().map(|site| site.placing(self.f));
        let size = self.drawing_units_per_unit_without_a_site();
        move |s| {
            let q = match &self.to_site {
                Some(t) => t.apply([s[0], s[1]]).ok()?,
                None => [s[0], s[1]],
            };
            let d = match &place {
                Some(place) => place(q),
                None => [q[0] * size, q[1] * size],
            };
            Some([d[0], d[1], s[2] * self.f])
        }
    }

    fn source_bbox(&self, r: [f64; 4]) -> Result<[f64; 4], String> {
        let Some(site) = &self.site else {
            let size = self.drawing_units_per_unit_without_a_site();
            return Ok([r[0] / size - 1.0, r[1] / size - 1.0, r[2] / size + 1.0, r[3] / size + 1.0]);
        };
        let a = site.from_drawing([r[0], r[1]], self.f);
        let b = site.from_drawing([r[2], r[3]], self.f);
        let bb = [a[0], a[1], b[0], b[1]];
        let e = self.from_site(site)?.map_or(Ok(bb), |to| crate::gis::site::envelope(bb, to))?;
        Ok([e[0] - 1.0, e[1] - 1.0, e[2] + 1.0, e[3] + 1.0])
    }

    fn from_site(&self, site: &Site) -> Result<Option<&crs::Transformer>, String> {
        if self.from_site.get().is_none() {
            let _ = self.from_site.set(transformer(&site.crs, &self.crs)?);
        }
        Ok(self.from_site.get().and_then(Option::as_ref))
    }

    fn in_source(&self, ring: &[XY]) -> Result<Vec<XY>, String> {
        let Some(site) = &self.site else {
            let size = self.drawing_units_per_unit_without_a_site();
            return Ok(ring.iter().map(|p| p.map(|v| v / size)).collect());
        };
        let to = self.from_site(site)?;
        ring.iter().map(|p| site.from_drawing(*p, self.f)).map(|p| to.map_or(Ok(p), |to| to.apply(p))).collect()
    }

    fn reach(&self, asked: &[XY]) -> Result<(), String> {
        let Invoer::Ahn(edition) = self.invoer else { return Ok(()) };
        if self.beyond.borrow().is_empty() {
            return Ok(());
        }
        let ring = self.in_source(asked)?;
        self.answers.borrow_mut().reach(&mut self.beyond.borrow_mut(), edition, &|square| covers_part_of(&ring, square))
    }

    pub fn stream(&self, rect: Option<[f64; 4]>, asked: Option<&[XY]>, spacing: f64, max_tiles: usize, progress: &dyn Fn(String), visit: &mut dyn FnMut(P3, Option<u8>, Option<Edition>) -> bool) -> Result<Pass, String> {
        let sb = rect.map(|r| self.source_bbox(r)).transpose()?;
        let place = self.placing();
        let mut read_any = false;
        let mut v = |s: &Sample, edition: Option<Edition>| -> bool {
            let Some(d) = place(s.xyz) else { return true };
            if let Some(r) = rect {
                if d[0] < r[0] || d[0] > r[2] || d[1] < r[1] || d[1] > r[3] {
                    return true;
                }
            }
            read_any = true;
            self.read.borrow_mut().extend(edition);
            visit(d, s.class, edition)
        };
        let mut pass = match &self.invoer {
            Invoer::Ahn(ed) => {
                let (rect, sb) = rect.zip(sb).ok_or(tr("geen gebied voor de AHN-puntenwolk", "no area for the AHN point cloud"))?;
                let ring = self.in_source(asked.unwrap_or(&corners(rect)))?;
                pointcloud::stream_ahn(sb, &|square| covers_part_of(&ring, square), *ed, spacing, max_tiles, progress, &mut |edition, s| v(s, Some(edition)))
            }
            Invoer::Bestand(p) => pointcloud::stream_file(p, sb, spacing / crs::plane_unit_in_metres(&self.crs), &self.crs, self.height_unit.metres, progress, &mut |s| v(s, None)),
        }?;
        if read_any {
            api::note_height_unit(&self.height_unit);
        }
        if pass.withheld {
            self.left_out.set(pass.what_was_left_out());
            self.note_left_out();
        }
        self.answers.borrow_mut().extend(std::mem::take(&mut pass.answers));
        self.beyond.borrow_mut().extend(std::mem::take(&mut pass.beyond));
        Ok(pass)
    }

    pub fn label(&self) -> String {
        match &self.invoer {
            Invoer::Ahn(_) => trf!("{}-puntenwolk", "{} point cloud", self.edition()),
            Invoer::Bestand(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    fn known_editions(&self) -> Option<Ref<'_, Editions>> {
        [&self.used, &self.read].into_iter().map(RefCell::borrow).find(|editions| !editions.is_empty())
    }

    fn edition(&self) -> String {
        self.known_editions().map_or_else(|| "AHN".into(), |editions| editions.name())
    }

    fn older_edition(&self) -> Option<String> {
        let known = self.known_editions()?;
        [&self.answers, &self.beyond].into_iter().find_map(|tiles| tiles.borrow().older_edition(&known))
    }

    pub fn nothing_given(&self) -> Option<String> {
        self.answers.borrow().nothing_given()
    }

    pub fn tiles(&self) -> usize {
        self.answers.borrow().given()
    }

    pub fn use_points_of(&self, editions: impl IntoIterator<Item = Edition>) {
        self.used.borrow_mut().extend(editions);
    }

    fn note_left_out(&self) {
        if !self.left_out.get().is_empty() {
            api::note(api::WITHHELD, self.left_out.get());
        }
    }

    pub fn note_editions(&self) {
        if let Some(said) = self.older_edition() {
            api::note(api::OLDER_EDITION, said);
        }
        if let Some(said) = self.answers.borrow().left_empty() {
            api::note(api::LEFT_EMPTY, said);
        }
    }

    pub fn too_few(&self, said: String, command: &str) -> String {
        let said = crate::import::followed_by(said, self.left_out.get());
        self.nothing_given().unwrap_or_else(|| crate::import::followed_by(self.way_out_after(said, command), &self.older_edition().unwrap_or_default()))
    }

    fn position(&self) -> crs::Position {
        match &self.site {
            Some(site) => crs::Placement::current().position_of_a_file(self.crs_from != "project", &self.crs, &site.crs),
            None if !self.crs.is_empty() => {
                let name = crs::known(&self.crs).map_or_else(|| self.crs.clone(), |info| format!("{} · {}", info.code, info.name));
                crs::Position::said(if crs::plane_unit_in_metres(&self.crs) == 1.0 {
                    trf!("{name} zonder omzetting.", "{name} without conversion.")
                } else {
                    trf!(
                        "{name}, alleen de eenheid is omgerekend. Stel voor de juiste plek op de kaart eerst de projectlocatie in.",
                        "{name}, only the unit was converted. For the right place on the map, set the project location first."
                    )
                })
            }
            None => crs::Position::said(tr("Tekeningcoördinaten. Het stelsel van het bestand is niet bekend.", "Drawing coordinates. The file's coordinate system is unknown.").into()),
        }
    }

    pub fn crs_label(&self) -> String {
        if self.crs.is_empty() { tr("zonder projectlocatie", "without a project location").into() } else { format!("{} ({})", self.crs, crs_source(self.crs_from)) }
    }

    pub fn way_out_after(&self, said: String, command: &str) -> String {
        let way_out = match (&self.invoer, &self.site) {
            (Invoer::Bestand(_), Some(site)) if self.crs_from != "opdracht" => crate::import::way_out(command, &self.crs, site),
            _ => String::new(),
        };
        crate::import::followed_by(said, &way_out)
    }

    pub fn attribution(&self) -> Option<String> {
        match &self.invoer {
            Invoer::Ahn(_) => Some(trf!("{} puntenwolk (Het Waterschapshuis, CC0)", "{} point cloud (Het Waterschapshuis, CC0)", self.edition())),
            Invoer::Bestand(_) => None,
        }
    }
}

fn corners([x0, y0, x1, y1]: [f64; 4]) -> [XY; 4] {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
}

fn disc(centre: XY, radius: f64) -> Vec<XY> {
    const CORNERS: u32 = 64;
    (0..CORNERS).map(|k| (std::f64::consts::TAU * f64::from(k) / f64::from(CORNERS)).sin_cos()).map(|(sin, cos)| [centre[0] + radius * cos, centre[1] + radius * sin]).collect()
}

fn covers_part_of(ring: &[XY], square: [f64; 4]) -> bool {
    const HARDLY_M2: f64 = 1e-3;
    let part: Vec<XY> = crate::gis::vector::clip_ring(ring, square).iter().map(|p| [p[0] - square[0], p[1] - square[1]]).collect();
    let twice: f64 = part.iter().zip(part.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum();
    twice.abs() > HARDLY_M2
}

fn transformer(from: &str, to: &str) -> Result<Option<crs::Transformer>, String> {
    if from.eq_ignore_ascii_case(to) { Ok(None) } else { crs::Transformer::new(from, to).map(Some) }
}

pub fn area(ctx: &Ctx, gebied: &Option<Vec<XY>>) -> Result<Option<Vec<XY>>, String> {
    Ok(boundary(ctx, gebied, None, None)?.map(|b| b.ring))
}

fn boundary(ctx: &Ctx, gebied: &Option<Vec<XY>>, picked: Option<Handle>, limit: Option<usize>) -> Result<Option<Boundary>, String> {
    if let Some(g) = gebied {
        let d: Vec<XY> = g.iter().map(|p| ctx.to_drawing(*p)).collect();
        let ring = match d.len() {
            2 => {
                let (x0, x1) = (d[0][0].min(d[1][0]), d[0][0].max(d[1][0]));
                let (y0, y1) = (d[0][1].min(d[1][1]), d[0][1].max(d[1][1]));
                corners([x0, y0, x1, y1]).to_vec()
            }
            n if n >= 3 => d,
            _ => return Err(tr("GEBIED: twee hoeken x,y;x,y of een veelhoek x,y;x,y;x,y;…", "GEBIED: two corners x,y;x,y or a polygon x,y;x,y;x,y;…").into()),
        };
        return Boundary::new(ring, ctx.f, |p| ctx.from_drawing(p)).map(Some).map_err(|why| format!("GEBIED: {why}"));
    }
    let sel = match picked {
        Some(h) => vec![h],
        None => bridge::selection()?,
    };
    let clear = if limit.is_some() {
        tr(" Wis de selectie voor het hele bestand of projectgebied.", " Clear the selection for the entire file or project area.")
    } else { "" };
    let Some(h) = outline_handle(&sel, clear)? else { return Ok(None) };
    let limit = limit.unwrap_or_else(|| TinVraag::default().max_driehoeken);
    let entity = bridge::entities(&[h])?.pop().flatten();
    drawn_boundary(entity.as_ref(), ctx.f, |r, sweep| {
        let step = (0.0008 * ctx.f / r).sqrt().min(0.01).max(std::f64::consts::TAU / (limit / 3) as f64);
        let n = (sweep / step).ceil().clamp(1.0, 8192.0) as usize;
        if sweep == std::f64::consts::TAU { n.next_multiple_of(4) } else { n }
    }).map(Some)
}

pub(crate) fn outline_handle(sel: &[Handle], clear: &str) -> Result<Option<Handle>, String> {
    match sel {
        [] => Ok(None),
        [h] => Ok(Some(*h)),
        _ => {
            let n = sel.len();
            Err(trf!("{n} objecten geselecteerd. Selecteer alleen de omtrek (één gesloten polylijn of cirkel).{clear}",
                "{n} objects selected. Select only the outline (one closed polyline or circle).{clear}"))
        }
    }
}

pub(crate) fn request_ring(e: Option<&EntityType>, f: f64) -> Result<(Vec<XY>, f64), String> {
    use crate::gis::klic_aanvraag::MAX_POINTS;
    use std::f64::consts::PI;
    let mut arcs = Vec::new();
    let poly = e.and_then(|e| super::grading::polyline(e, |r, sweep| {
        arcs.push((r, sweep));
        1
    }));
    let lines = poly.as_ref().map_or(0, |(pts, _)| pts.len() - arcs.len());
    let steps = |r: f64, sweep: f64, tolerance: f64| (sweep / super::grading::arc_step(r, tolerance).min(PI)).ceil() as usize;
    let mut high = arcs.iter().map(|&(r, _)| r).fold(0.0, f64::max);
    if high > 0.0 && lines + arcs.len() < MAX_POINTS {
        let mut low = 0.0;
        for _ in 0..52 {
            let mid = (low + high) / 2.0;
            let chords: usize = arcs.iter().map(|&(r, sweep)| steps(r, sweep, mid).min(MAX_POINTS)).sum();
            if lines + chords < MAX_POINTS {
                high = mid;
            } else {
                low = mid;
            }
        }
    }
    let mut inset = 0.0_f64;
    let boundary = drawn_boundary(e, f, |r, sweep| {
        let n = if sweep == 2.0 * PI { MAX_POINTS - 1 } else { steps(r, sweep, high) };
        inset = inset.max(r * (1.0 - (sweep / (2.0 * n as f64)).cos()));
        n
    })?;
    Ok((boundary.ring, inset))
}

fn drawn_boundary(e: Option<&EntityType>, f: f64, mut steps: impl FnMut(f64, f64) -> usize) -> Result<Boundary, String> {
    use std::f64::consts::TAU;
    let e = e.ok_or(tr("De gekozen omtrek ontbreekt. Selecteer hem opnieuw.", "The selected outline is missing. Select it again."))?;
    let kind = match e {
        EntityType::Polyline2D(_) => "2D POLYLINE",
        EntityType::Polyline3D(_) => "3D POLYLINE",
        _ => e.as_entity().entity_type(),
    };
    let layer = &e.common().layer;
    let label = trf!("{kind} op laag {layer}", "{kind} on layer {layer}");
    let points = match e {
        EntityType::Circle(c) if c.radius > 0.0 => {
            let count = steps(c.radius, TAU);
            let pts = (0..count).map(|i| {
                let a = TAU * i as f64 / count as f64;
                [c.center.x + c.radius * a.cos(), c.center.y + c.radius * a.sin(), c.center.z]
            }).collect();
            crate::geoexport::to_world(c.normal, pts)
        }
        _ => {
            let Some((pts, true)) = super::grading::polyline(e, steps) else {
                return Err(trf!("{label}: kies één gesloten polylijn of cirkel.", "{label}: choose one closed polyline or circle."));
            };
            pts
        }
    };
    let ring = points.into_iter().map(|[x, y, _]| [x, y]).collect();
    Boundary::new(ring, f, |p| p).map_err(|why| format!("{label}: {why}"))
}

pub fn crs_source(from: &str) -> &'static str {
    match from {
        "bestand" => tr("bestand", "file"),
        ".prj" => ".prj",
        "AHN" => "AHN",
        "opdracht" => tr("opgegeven", "given"),
        _ => tr("project", "project"),
    }
}

pub fn bounds<const N: usize>(ring: &[[f64; N]]) -> [f64; 4] {
    ring.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

const MAX_CELLS: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct TinVraag {
    pub invoer: Invoer,
    pub klassen: Klassen,
    pub cel: f64,
    pub tol: f64,
    pub max_driehoeken: usize,
    pub gat: Option<f64>,
    pub gebied: Option<Vec<XY>>,
    pub smrf: Smrf,
}

impl Default for TinVraag {
    fn default() -> Self {
        Self {
            invoer: Invoer::Ahn(AskedEdition::default()),
            klassen: Klassen::Default,
            cel: 0.5,
            tol: 0.10,
            max_driehoeken: 200_000,
            gat: None,
            gebied: None,
            smrf: Smrf { slope: 0.3, ..Smrf::default() },
        }
    }
}

impl TinVraag {
    pub const MIN_GAP: f64 = 2.0;
    pub const ARGS: &'static [&'static str] = &["BRON", "BESTAND", "EDITIE", "KLASSEN", "TOL", "MAX", "GAT", "GEBIED", "HELLING", "VENSTER"];

    pub fn from_args(args: &Args) -> Result<TinVraag, String> {
        let defaults = Self::default();
        Ok(TinVraag {
            invoer: Invoer::from_args(args)?,
            klassen: Klassen::from_args(args)?,
            cel: args.f64("CEL")?.unwrap_or(defaults.cel).clamp(0.05, 100.0),
            tol: args.f64("TOL")?.unwrap_or(defaults.tol).max(0.0),
            max_driehoeken: args.f64("MAX")?.map(|m| m as usize).unwrap_or(defaults.max_driehoeken).clamp(1_000, 2_000_000),
            gat: args.f64("GAT")?.map(|gap| gap.max(0.0)),
            gebied: args.points("GEBIED")?,
            smrf: smrf_args(args)?,
        })
    }
}

type FromEdition = (P3, Option<Edition>);

pub struct Grond {
    pub points: Vec<FromEdition>,
    pub read: u64,
    pub filtered: bool,
    pub cell: f64,
    pub pass: Pass,
    classes: ClassCounts,
    water: water::Water,
    duplicates: String,
}

#[allow(clippy::too_many_arguments)]
fn ground_points(
    bron: &Bron,
    rect: Option<[f64; 4]>,
    asked: Option<&[XY]>,
    boundary: Option<&Boundary>,
    klassen: &Klassen,
    cell: f64,
    smrf: &Smrf,
    max_tiles: usize,
    terrain: bool,
    cancelled: &dyn Fn() -> bool,
    counted: &dyn Fn(&ClassCounts),
    progress: &dyn Fn(String),
) -> Result<Grond, String> {
    let f = bron.f;
    let mut grid = CellGrid::new(cell * f, MAX_CELLS, klassen.filter(0));
    if terrain { grid.prefer(|(_, water): (Option<Edition>, bool)| !water); }
    let mut classes = ClassCounts::default();
    let mut read = 0u64;
    let check = terrain && matches!(&bron.invoer, Invoer::Bestand(path) if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xyz")));
    let mut heights = HashMap::<_, _, crate::quick_hash::QuickHash>::default();
    let mut differences = 0usize;
    let mut limited = false;
    let pass = bron.stream(rect, asked, cell / 2.0, max_tiles, progress, &mut |p, c, edition| {
        if cancelled() { return false; }
        let inside = boundary.is_none_or(|b| b.includes(p));
        if !inside && !boundary.is_some_and(|b| b.near(p)) {
            return true;
        }
        if inside {
            *classes.0.entry(c).or_default() += 1;
        }
        if noise(c) {
            return true;
        }
        read += u64::from(inside);
        if check && inside {
            let at = [p[0], p[1]].map(|v| (v / f * 1000.0).round() as i64);
            if let Some(&first) = heights.get(&at) {
                differences += usize::from(terrein::observations::different(p[2] - first, f));
            } else if heights.len() < MAX_CELLS {
                heights.insert(at, p[2]);
            } else {
                limited = true;
            }
        }
        grid.add(p, (edition, c == Some(9)), klassen.wanted(c));
        true
    })?;
    if cancelled() { return Err(tr("Geannuleerd", "Cancelled").into()); }
    if let Some(said) = bron.nothing_given() { return Err(said); }
    drop(heights);
    let mut duplicates = if differences == 0 {
        String::new()
    } else {
        trf!(
            " Voor het uitdunnen: {differences} punten op dezelfde plek met meer dan 5 cm verschil ten opzichte van de eerste hoogte.",
            " Before thinning: {differences} points at the same position differing from the first height by more than 5 cm."
        )
    };
    if limited {
        let n = grouped(MAX_CELLS as f64, 0);
        duplicates += &trf!(
            " Dubbele hoogten zijn alleen geteld op de eerste {n} verschillende plekken. Alle punten zijn verwerkt voor het terrein.",
            " Duplicate heights were counted only at the first {n} distinct positions. All points were processed for the terrain."
        );
    }
    counted(&classes);
    let filtered = klassen.filter(classes.0.get(&Some(2)).copied().unwrap_or_default()) && !grid.is_empty();
    let mut water = Vec::new();
    let mut points: Vec<FromEdition> = if filtered {
        progress(trf!("Grondfilter (SMRF) over {} cellen…", "Ground filter (SMRF) over {} cells…", grouped(grid.len() as f64, 0)));
        let lows: Vec<_> = grid.lowest().into_iter().map(|(p, (edition, _))| (p, edition)).collect();
        let m: Vec<P3> = lows.iter().map(|(p, _)| [p[0] / f, p[1] / f, p[2] / f]).collect();
        let s = Smrf { cell: smrf.cell.max(grid.cell() / f), ..*smrf };
        let mask = grondfilter::ground(&m, &s)?;
        let (lows, m): (Vec<FromEdition>, Vec<P3>) = lows.into_iter().zip(m).zip(mask).filter(|(_, g)| *g).map(|(pm, _)| pm).unzip();
        let keep = grondfilter::without_spikes(&m, grid.cell() / f, grondfilter::SPIKE);
        lows.into_iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| p).collect()
    } else {
        grid.kept().into_iter().map(|(p, (edition, wet))| {
            if terrain { water.push(wet); }
            (p, edition)
        }).collect()
    };
    let cell = grid.cell() / f;
    drop(grid);
    let water = water::Water::from_returns(&mut points, &water, cell, f);
    Ok(Grond { points, read, filtered, cell, pass, classes, water, duplicates })
}

const COMMAND: &str = "CIV_TIN BESTAND=";

pub(crate) fn create_tin(opt: &CivielOptions, v: &TinVraag, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    let samples = Samples::read(opt, v, None, &|| false, &|_| {}, progress)?;
    let terrain = samples.triangulate(v, &|| false, progress)?;
    samples.draw(v, terrain, choice, progress)
}

pub struct Samples {
    ctx: Ctx,
    bron: Bron,
    boundary: Option<Boundary>,
    gap: f64,
    g: Grond,
}

pub struct Terrain {
    tin: terrein::Tin,
    inside: usize,
    cut: String,
    pub capped: bool,
    pub error_m: f64,
}

impl Terrain {
    pub fn triangles(&self) -> usize { self.tin.triangles.len() }

    pub fn bounds(&self) -> [f64; 4] { terrein::tin_bbox(&self.tin) }
}

fn survey_gap(points: &[FromEdition], units: f64) -> f64 {
    let plan: Vec<_> = points.iter().map(|(p, _)| [p[0] / units, p[1] / units, 0.0]).collect();
    let [x, y, u, v] = bounds(&plan);
    let guess = ((u - x) * (v - y) / plan.len().max(1) as f64).sqrt();
    let spacing = super::mesh::spacing(&plan, (1.5 * guess).clamp(2.0, 100.0)).unwrap_or(0.0);
    let proposed = 1.2 * spacing;
    TinVraag::MIN_GAP.max((proposed * 10.0).ceil() / 10.0)
}

impl Samples {
    pub fn read(opt: &CivielOptions, v: &TinVraag, picked: Option<ocs_plugin_api::host::codec::Handle>, cancelled: &dyn Fn() -> bool, counted: &dyn Fn(&ClassCounts), progress: &dyn Fn(String)) -> Result<Self, String> {
        let ctx = Ctx::new(opt)?;
        let f = ctx.f;
        let mut boundary = boundary(&ctx, &v.gebied, picked, Some(v.max_driehoeken))?;
        let bron = Bron::open(&ctx, &v.invoer)?;
        let rect = match (&boundary, &v.invoer) {
            (Some(b), _) => Some(bounds(&b.ring)),
            (None, Invoer::Ahn(_)) => ctx.site.as_ref().map(|s| s.drawing_rect(f)),
            (None, Invoer::Bestand(_)) => None,
        };
        let cel = match rect {
            Some(r) => v.cel.max(((r[2] - r[0]) * (r[3] - r[1]) / (f * f) / MAX_CELLS as f64).sqrt()),
            None => v.cel,
        };
        let margin = v.gat.unwrap_or(TinVraag::MIN_GAP).max(3.0 * cel);
        let read = |margin: f64, boundary: &mut Option<Boundary>| {
            let margin = margin * f;
            if let Some(b) = boundary.as_mut() {
                b.margin = margin;
            }
            let read_rect = match (rect, boundary.as_ref()) {
                (Some([x, y, u, v]), Some(_)) => Some([x - margin, y - margin, u + margin, v + margin]),
                _ => rect,
            };
            progress(trf!("{} lezen…", "Reading {}…", bron.label()));
            ground_points(&bron, read_rect, boundary.as_ref().map(|b| b.ring.as_slice()), boundary.as_ref(), &v.klassen, cel, &v.smrf, 64, true, cancelled, counted, progress)
        };
        let mut g = read(margin, &mut boundary)?;
        let mut gap = v.gat.unwrap_or_else(|| survey_gap(&g.points, f));
        if gap > 0.0 { gap = gap.max(3.0 * g.cell); }
        if gap > margin && boundary.is_some() && matches!(v.invoer, Invoer::Bestand(_)) {
            drop(g);
            g = read(gap, &mut boundary)?;
            gap = gap.max(3.0 * g.cell);
        }
        bron.use_points_of(g.points.iter().filter_map(|p| p.1));
        Ok(Self { ctx, bron, boundary, gap, g })
    }

    pub fn counts(&self) -> &ClassCounts { &self.g.classes }

    pub fn cell(&self) -> f64 { self.g.cell }

    pub fn why_larger_cells(&self, asked: f64) -> Option<String> {
        (self.g.cell > asked * 1.001).then(|| {
            let most = grouped(MAX_CELLS as f64, 0);
            trf!("{} m geeft meer dan {most} cellen", "{} m gives more than {most} cells", fmt(asked))
        })
    }

    pub fn water_off_level(&self) -> Option<String> {
        self.g.water.off_level.map(|(off, [x, y])| {
            let place = format!("{x:.1},{y:.1}");
            trf!("Bij {place} ligt het getekende waterpeil {} m naast de metingen daar.", "Near {place} the drawn water level is {} m off the measurements there.", fmt(off))
        })
    }

    pub fn gap(&self) -> f64 { self.gap }

    pub fn older_edition(&self) -> Option<String> {
        self.bron.older_edition().map(|_| trf!("Punten uit {}: de server geeft AHN5 niet voor het hele gebied.", "Points from {}: the server does not give AHN5 for the whole area.", self.bron.edition()))
    }

    pub fn has_water_surface(&self) -> bool { self.g.water.largest.is_some() }

    pub fn fitting_tolerance(&self, v: &TinVraag, cancelled: &dyn Fn() -> bool, testing: &dyn Fn(f64)) -> Result<Option<(f64, usize)>, String> {
        if self.g.water.bank.len() > v.max_driehoeken / 2 { return Ok(None); }
        let (lo, hi) = self.g.points.iter().map(|(p, _)| p[2]).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), z| (lo.min(z), hi.max(z)));
        let last = (((hi - lo) * 1000.0 / self.ctx.f).ceil() as u64).saturating_add(1);
        let mut failed = (v.tol * 1000.0).floor() as u64;
        let mut fits: Option<(u64, usize)> = None;
        let mut trial = v.clone();
        while failed < last {
            if cancelled() { return Err(tr("Geannuleerd", "Cancelled").into()); }
            let mm = if let Some((upper, _)) = fits {
                if upper - failed <= (failed / 12).max(1) { break; }
                failed + (upper - failed) / 2
            } else {
                failed.saturating_add((failed / 2).max(10)).min(last)
            };
            trial.tol = mm as f64 / 1000.0;
            testing(trial.tol);
            let result = self.triangulate(&trial, cancelled, &|_| {})?;
            if result.capped {
                failed = mm;
            } else {
                fits = Some((mm, result.triangles()));
            }
        }
        Ok(fits.map(|(mm, triangles)| (mm as f64 / 1000.0, triangles)))
    }

    pub fn triangulate(&self, v: &TinVraag, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<Terrain, String> {
        let Self { ctx, bron, boundary, g, .. } = self;
        let water = &g.water;
        let f = ctx.f;
        let boundary = boundary.as_ref();
        let counts = g.classes.report(&v.klassen);
        if !counts.is_empty() {
            api::note(api::POINT_CLASSES, counts.trim());
        }
        let points: Vec<_> = g.points.iter().map(|p| p.0).collect();
        let inside = points.iter().filter(|&&p| boundary.is_none_or(|b| b.includes(p))).count();
        let mut cut = String::new();
        if water.isolated > 0 {
            let count = grouped(water.isolated as f64, 0);
            cut.push_str(&trf!(" {count} losse waterpunten weggelaten omdat ze geen groep van minstens drie vormen.", " Omitted {count} isolated water points in groups of fewer than three."));
        }
        if inside < 3 {
            return Err(bron.too_few(trf!(
                "{} {} in het gebied ({}): te weinig voor een terrein (kies andere KLASSEN of KLASSEN=AUTO).",
                "{} {} in the area ({}): too few for a terrain (choose other KLASSEN or KLASSEN=AUTO).",
                inside,
                v.klassen.points(g.filtered),
                bron.label()
            ) + &counts + &cut, COMMAND));
        }
        progress(trf!("Driehoeken kiezen uit {} {}…", "Choosing triangles from {} {}…", points.len(), v.klassen.points(g.filtered)));
        let gap = self.gap * f;
        let limit = v.max_driehoeken;
        let mut budget = limit;
        let (mut tin, capped, max_error, gap_area) = loop {
            let t = dunnen::greedy_tin_until_cancelled(&points, v.tol * f, budget, gap, &water.bank, cancelled).map_err(|why| why + &counts)?;
            let faces: Vec<_> = t.triangles.iter().map(|tr| tr.map(|i| t.points[i])).collect();
            let Some(b) = boundary else {
                let tin = terrein::Tin::from_faces(&faces).ok_or(tr("geen driehoeken", "no triangles"))?;
                break (tin, t.capped, t.max_error, t.gap_area / (f * f));
            };
            let excess = match b.cut(&faces, limit).map_err(|why| why + &counts)? {
                Cut::Terrain(cut) => break (cut, t.capped || budget < limit, t.max_error, 0.0),
                Cut::Excess(n) => n,
            };
            if budget <= 8 {
                return Err(trf!("De omtrek vergt meer dan {limit} driehoeken. Verhoog MAX of kies een kleiner gebied.", "The boundary needs more than {limit} triangles. Increase MAX or choose a smaller area.") + &counts);
            }
            budget = budget.min(faces.len()).saturating_sub(excess.max(budget / 20)).max(budget / 2);
        };
        if let Some(b) = boundary {
            let wanted = b.area;
            let covered = tin.plan_area();
            api::note("oppervlakte_m2", covered / (f * f));
            cut.push_str(tr(" Het terrein is langs de omtrek afgeknipt.", " The terrain was cut at the boundary."));
            if budget < limit {
                cut.push_str(tr(" Voor de omtrek is het terrein verder uitgedund om binnen MAX te blijven.", " The terrain was thinned further to keep the boundary within MAX."));
            }
            if points.len() > inside {
                cut.push_str(&trf!(" Aantal steunpunten buiten de omtrek: {}.", " Outside points used for the boundary: {}.", points.len() - inside));
            }
            if wanted - covered > wanted * 1e-8 {
                cut.push_str(&trf!(" De punten dekken niet het hele gebied: {} van {} m² heeft terrein.", " The points do not cover the whole area: {} of {} m² has terrain.", fmt(covered / (f * f)), fmt(wanted / (f * f))));
            }
        }
        if gap_area >= 0.5 {
            api::note("open_m2", gap_area);
            let area = grouped(gap_area, 0);
            cut.push_str(&trf!(" Binnen de buitenrand is {area} m² zonder meetpunten opengelaten.", " Left {area} m² open inside the outer boundary where measurements were missing."));
        }
        if let Some((_, [low, high])) = water.largest {
            api::note("watercorrectie_m", water.adjustment);
            let levels = if high - low < 0.001 { fmt(low) } else { format!("{} {} {}", fmt(low), tr("tot", "to"), fmt(high)) };
            cut.push_str(&trf!(" Water per oppervlak getekend, grootste watervlak op {levels} m. Grootste aanpassing aan een waterpunt: {} m.", " Water drawn as separate surfaces, largest at {levels} m. Largest water point adjustment: {} m.", fmt(water.adjustment)));
        }
        if let Some(said) = self.water_off_level() {
            cut.push_str(&format!(" {said}"));
        }
        if let Some(why) = self.why_larger_cells(v.cel) {
            cut.push_str(&trf!(" Cellen van {} m gebruikt: {why}.", " Used cells of {} m: {why}.", fmt(g.cell)));
        }
        if matches!(v.invoer, Invoer::Ahn(_)) {
            tin.reference = super::heights::HeightReference::nap();
        }
        Ok(Terrain { tin, cut, inside, capped, error_m: max_error / f })
    }

    pub fn draw(&self, v: &TinVraag, terrain: Terrain, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
        let Self { ctx, bron, g, .. } = self;
        let f = ctx.f;
        let Terrain { ref tin, cut, inside, capped, error_m } = terrain;
        api::note_height_unit(&bron.height_unit);
        bron.note_left_out();
        let name = terrein::next_name();
        let how = match &v.klassen {
            _ if g.filtered => tr("grondfilter (SMRF)", "ground filter (SMRF)").to_string(),
            Klassen::Default => Klassen::Lijst(GROUND_CLASSES.into_iter().filter(|c| g.classes.0.contains_key(&Some(*c))).collect()).label(),
            classes => classes.label(),
        };
        let claim = v.klassen.claim(g.filtered);
        let how = claim.after(how);
        let source = trf!("{}, {}, cel {} m, tol {} m", "{}, {}, cell {} m, tol {} m", bron.label(), how, fmt(g.cell), fmt(v.tol));
        use super::levering::{Origin, Placement};
        let origin = if matches!(v.invoer, Invoer::Ahn(_)) { Origin::Model } else { Origin::Survey };
        let placement = Placement::plan(choice, ctx.opt.nlcs.status, origin, &[(tin, Default::default())])?;
        let mut out = Out::default();
        let (faces_l, meshes) = terrein::draw(ctx, tin, &name, &source, 0.0, &placement.stamp(0), &mut out)?;
        let (zmin, zmax) = tin.range();
        api::note("terrein", name.clone());
        api::note("driehoeken", tin.triangles.len());
        api::note("punten", tin.points.len());
        api::note("laag", faces_l.name.clone());
        api::note("hoogte_min", zmin / f);
        api::note("hoogte_max", zmax / f);
        api::note("bron", bron.label());
        api::note("crs", bron.crs_label());
        api::note("punten_gelezen", g.read);
        api::note(if claim == GroundClaim::Ground { "punten_grond" } else { "punten_klassen" }, inside);
        api::note("grondfilter", g.filtered);
        api::note("klassen", v.klassen.label());
        api::note("cel_m", g.cell);
        api::note("tol_m", v.tol);
        api::note("gat_m", self.gap);
        api::note("max_fout_m", error_m);
        api::note("begrensd", capped);
        if bron.tiles() > 0 {
            api::note("tegels", bron.tiles());
            api::note("opgehaald_mb", g.pass.bytes as f64 / 1e6);
        }
        progress(tr("Terrein tekenen…", "Drawing the terrain…").into());
        let status = faces_l.name.chars().next().unwrap_or('B').to_string();
        bron.note_editions();
        let (drawn, replaced) = bridge::credited(&name, bron.attribution(), || {
            let written = out.write_from(&name, &bron.invoer.group(), bron.position())?;
            let handles = &written.drawn;
            let new = &handles[..meshes.min(handles.len())];
            bridge::index_add("tin", &status, new, false);
            let replaced = placement.apply(&name, new)?;
            Ok((written, replaced))
        })?;
        let handles = &drawn.drawn;
        let written = handles.len();
        let capped = if capped {
            trf!(", begrensd op {} driehoeken: grootste afwijking {} m", ", capped at {} triangles: largest deviation {} m", v.max_driehoeken, fmt((error_m * 100.0).round() / 100.0))
        } else {
            String::new()
        };
        Ok(bron.way_out_after(drawn.tell(trf!(
            "{}: {} {} na uitdunnen in het gebied, {} hoekpunten, {} driehoeken, {} tot {} m ({}{}; {}, cel {} m, opening {} m, tol {} m{}) — {} elementen op {}.",
            "{}: {} {} retained in the area, {} vertices, {} triangles, {} to {} m ({}{}; {}, cell {} m, gap {} m, tol {} m{}) — {} entities on {}.",
            name,
            grouped(inside as f64, 0),
            v.klassen.points(g.filtered),
            grouped(tin.points.len() as f64, 0),
            grouped(tin.triangles.len() as f64, 0),
            nap(zmin / f, 2),
            nap(zmax / f, 2),
            bron.label(),
            if g.filtered { tr(", grond gevonden met het grondfilter", ", ground found by the ground filter") } else { "" },
            how,
            fmt(g.cell),
            fmt(self.gap),
            fmt(v.tol),
            capped,
            written,
            faces_l.name
        ) + &g.duplicates + &cut + &placement.report(replaced, &handles[..meshes.min(handles.len())])), COMMAND))
    }
}


pub fn fmt(v: f64) -> String {
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if crate::lang::current() == crate::lang::Lang::Nl { s.replace('.', ",") } else { s.to_string() }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grondbron {
    pub invoer: Invoer,
    pub klassen: Klassen,
    pub strook: f64,
    pub smrf: Smrf,
}

impl Grondbron {
    pub const ARGS: &'static [&'static str] = &["BRON", "BESTAND", "EDITIE", "KLASSEN", "STROOK", "HELLING", "VENSTER"];

    pub fn from_args(args: &Args) -> Result<Option<Grondbron>, String> {
        let wanted = match args.str("BRON").map(|s| s.to_ascii_uppercase()).as_deref() {
            Some("PUNTENWOLK") | Some("WOLK") => true,
            Some("TIN") | Some("AHN") | Some("AUTO") => false,
            Some(_) => return Err(tr("BRON: PUNTENWOLK (of TIN)", "BRON: PUNTENWOLK (or TIN)").into()),
            None => args.str("BESTAND").is_some() || args.str("STROOK").is_some(),
        };
        if !wanted {
            return Ok(None);
        }
        Ok(Some(Grondbron {
            invoer: Invoer::from_args(args)?,
            klassen: Klassen::from_args(args)?,
            strook: args.f64("STROOK")?.unwrap_or(1.0).clamp(0.1, 50.0),
            smrf: smrf_args(args)?,
        }))
    }
}

const BLOCK: f64 = 100.0;
const FILTER_MARGIN: f64 = 20.0;

pub struct Strook {
    bron: Bron,
    g: Grondbron,
    f: f64,
    bins: HashMap<(i64, i64), Vec<FromEdition>>,
    bin: f64,
    blocks: HashSet<(i64, i64)>,
    whole: bool,
    err: Option<String>,
    filtered: bool,
    classes: ClassCounts,
    sampled: bool,
}

impl Strook {
    pub fn new(ctx: &Ctx, g: &Grondbron) -> Result<Strook, String> {
        let bron = Bron::open(ctx, &g.invoer)?;
        Ok(Strook { bron, g: g.clone(), f: ctx.f, bins: HashMap::new(), bin: g.strook * ctx.f, blocks: HashSet::new(), whole: false, err: None, filtered: false, classes: ClassCounts::default(), sampled: false })
    }

    fn key(&self, p: XY) -> (i64, i64) {
        ((p[0] / self.bin).floor() as i64, (p[1] / self.bin).floor() as i64)
    }

    fn load(&mut self, rect: Option<[f64; 4]>, asked: Option<&[XY]>) -> Result<(), String> {
        let f = self.f;
        let may_filter = self.g.klassen.filter(0);
        let m = if may_filter { FILTER_MARGIN * f } else { 0.0 };
        let wide = rect.map(|r| [r[0] - m, r[1] - m, (r[2] + m).next_down(), (r[3] + m).next_down()]);
        let cell = (self.g.strook / 4.0).clamp(0.05, 0.5);
        let g = ground_points(&self.bron, wide, asked, None, &self.g.klassen, cell, &self.g.smrf, 4, false, &|| false, &|_| {}, &|_| {})?;
        self.filtered |= g.filtered;
        for (c, n) in g.classes.0 {
            *self.classes.0.entry(c).or_default() += n;
        }
        for (p, edition) in g.points {
            if rect.is_none_or(|r| p[0] >= r[0] && p[0] < r[2] && p[1] >= r[1] && p[1] < r[3]) {
                let k = self.key([p[0], p[1]]);
                self.bins.entry(k).or_default().push((p, edition));
            }
        }
        Ok(())
    }

    pub fn height(&mut self, p: XY) -> Option<f64> {
        if self.err.is_some() {
            return None;
        }
        let half = self.bin / 2.0;
        if self.bron.indexed() {
            let b = BLOCK * self.f;
            let strip = disc(p, half);
            let (i0, i1) = (((p[0] - half) / b).floor() as i64, ((p[0] + half) / b).floor() as i64);
            let (j0, j1) = (((p[1] - half) / b).floor() as i64, ((p[1] + half) / b).floor() as i64);
            for i in i0..=i1 {
                for j in j0..=j1 {
                    if self.blocks.insert((i, j)) {
                        let r = [i as f64 * b, j as f64 * b, (i + 1) as f64 * b, (j + 1) as f64 * b];
                        if let Err(e) = self.load(Some(r), Some(&strip)) {
                            self.err = Some(e);
                            return None;
                        }
                    }
                }
            }
            if let Err(e) = self.bron.reach(&strip) {
                self.err = Some(e);
                return None;
            }
        } else if !self.whole {
            self.whole = true;
            if let Err(e) = self.load(None, None) {
                self.err = Some(e);
                return None;
            }
        }
        let (ki, kj) = self.key(p);
        let mut zs: Vec<f64> = Vec::new();
        for i in ki - 1..=ki + 1 {
            for j in kj - 1..=kj + 1 {
                if let Some(v) = self.bins.get(&(i, j)) {
                    let near = || v.iter().filter(|(q, _)| (q[0] - p[0]).hypot(q[1] - p[1]) <= half);
                    zs.extend(near().map(|(q, _)| q[2]));
                    self.bron.use_points_of(near().filter_map(|(_, edition)| *edition));
                }
            }
        }
        if zs.is_empty() {
            return None;
        }
        self.sampled = true;
        zs.sort_by(f64::total_cmp);
        let n = zs.len();
        let med = if n % 2 == 1 { zs[n / 2] } else { (zs[n / 2 - 1] + zs[n / 2]) / 2.0 };
        Some(med / self.f)
    }

    pub fn label(&self) -> String {
        let claim = self.g.klassen.claim(self.filtered);
        trf!(
            "puntenwolk {} (strook {} m{})",
            "point cloud {} (strip {} m{})",
            self.bron.label(),
            fmt(self.g.strook),
            if self.filtered { tr(", grondfilter", ", ground filter").into() } else if claim == GroundClaim::Ground { String::new() } else { claim.after(format!(", {}", self.g.klassen.label())) }
        )
    }

    pub fn attribution(&self) -> Option<String> {
        self.bron.attribution()
    }

    pub fn note_source(&self) {
        self.bron.note_editions();
        let report = self.classes.report(&self.g.klassen);
        if !report.is_empty() {
            api::note(api::POINT_CLASSES, report.trim());
        }
    }

    pub fn unread(&self) -> Option<String> {
        self.err.clone()
    }

    pub fn error(&self) -> Option<String> {
        if self.sampled {
            return self.unread();
        }
        self.unread().or_else(|| self.bron.nothing_given()).or_else(|| Some({
            let mut reason = trf!("geen {} van {} langs de as.", "no {} of {} along the alignment.", self.g.klassen.points(self.filtered), self.bron.label());
            if let Klassen::Lijst(_) = self.g.klassen {
                reason.push_str(&self.classes.report(&self.g.klassen));
                reason.push_str(tr(" Kies andere klassen of KLASSEN=AUTO.", " Choose other classes or KLASSEN=AUTO."));
            }
            crate::import::followed_by(reason, self.bron.left_out.get())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let a = Args::parse("BRON=PUNTENWOLK KLASSEN=2;9;26 CEL=0,25 TOL=0.05 MAX=50000 GEBIED=1,2;3,4 HELLING=0.5");
        let v = TinVraag::from_args(&a).unwrap();
        assert_eq!(v.invoer, Invoer::Ahn(AskedEdition::NewestAvailable));
        assert_eq!(v.klassen, Klassen::Lijst(vec![2, 9, 26]));
        assert_eq!((v.cel, v.tol, v.max_driehoeken), (0.25, 0.05, 50_000));
        assert_eq!(v.gebied, Some(vec![[1.0, 2.0], [3.0, 4.0]]));
        assert_eq!(v.smrf.slope, 0.5);
        assert_eq!(Klassen::from_args(&Args::parse("KLASSEN=auto")).unwrap(), Klassen::Auto);
        assert!(Klassen::from_args(&Args::parse("KLASSEN=grond")).is_err());
        assert!(Invoer::from_args(&Args::parse("BESTAND=/bestaat/niet.laz")).is_err());
        assert_eq!(Invoer::from_args(&Args::parse("EDITIE=ahn4")).unwrap(), Invoer::Ahn(AskedEdition::Only(Edition::Ahn4)));
        assert_eq!(Invoer::from_args(&Args::parse("EDITIE=AHN5")).unwrap(), Invoer::Ahn(AskedEdition::Only(Edition::Ahn5)));
        assert_eq!(Grondbron::from_args(&Args::parse("AS=E9E")).unwrap(), None);
        let g = Grondbron::from_args(&Args::parse("AS=E9E BRON=PUNTENWOLK STROOK=2")).unwrap().unwrap();
        assert_eq!(g.strook, 2.0);
        assert!(Grondbron::from_args(&Args::parse("BRON=TIN")).unwrap().is_none());
        assert!(fmt(0.5) == "0,5" || fmt(0.5) == "0.5");
        assert_eq!(fmt(2.0), "2");
    }

    #[test]
    fn two_waters_keep_their_own_level_wherever_the_bank_between_them_falls() {
        use crate::bridge::replacement_test_host::Drawing;
        use crate::civiel::grading::{volume_tin, DesignPick, VolumeRequest};
        use ocs_plugin_api::host::codec::CadDocument;

        const SPACING: f64 = 0.25;
        for (tab, shift) in [(208_249, 0.249), (208_250, 0.250)] {
            let file = std::env::temp_dir().join(format!("two-waters-{}-{tab}.las", std::process::id()));
            let mut survey = las::Writer::from_path(&file, las::Header::default()).unwrap();
            for (column, row) in (0..=80).flat_map(|column| (-4..=84).map(move |row| (column, row))) {
                let bank = (38..=42).contains(&column);
                if !bank && !(0..=80).contains(&row) { continue; }
                let (z, class) = if bank { (4.0, 2) } else { (if column < 38 { 1.0 } else { 3.0 }, 9) };
                let (x, y) = (f64::from(column) * SPACING + shift, f64::from(row) * SPACING);
                survey.write_point(las::Point { x, y, z, classification: las::point::Classification::new(class).unwrap(), ..Default::default() }).unwrap();
            }
            survey.close().unwrap();

            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let mut made = Default::default();
            crate::settings::with_test_file(|| made = bridge::with_command_context(target, None, None, || {
                let asked = Args::parse(&format!("BESTAND={} CEL=0.2 GEBIED={shift},0;{},20", file.display(), shift + 20.0));
                create_tin(&CivielOptions::default(), &TinVraag::from_args(&asked).unwrap(), &super::super::levering::Choice::Default, &|_| {}).unwrap();
                let level = CivielOptions { level: 2.0, ..Default::default() };
                let request = VolumeRequest { design: DesignPick::Level, ground: None, loose: 1.0, compaction: 1.0, bands: 0, compare: false };
                api::take();
                volume_tin(&level, request, &|_| {}).unwrap();
                api::take()
            }));
            std::fs::remove_file(&file).unwrap();

            let drawn = drawing.doc.lock().unwrap();
            let everything = drawn.model_space_entities().map(|entity| entity.common().handle).collect();
            let terrain = terrein::Tin::from_document_with(&drawn, &everything).unwrap().unwrap();
            let levels = [5.0, 15.0].map(|x| terrain.height([x + shift, 10.0]).unwrap());
            assert!((levels[0] - 1.0).abs() < 0.001 && (levels[1] - 3.0).abs() < 0.001, "{shift}: {levels:?}");
            let volume = |name: &str| made.get(name).and_then(serde_json::Value::as_f64).unwrap();
            let (cut, fill) = (volume("afgraven_m3"), volume("ophogen_m3"));
            assert!((cut - 235.833).abs() < 0.001 && (fill - 185.833).abs() < 0.001, "{shift}: cut {cut}, fill {fill}");
        }
    }

    #[test]
    fn a_tin_from_the_unclassified_test_scan() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/puntenwolk/onbewerkt.las");
        let k = Klassen::from_args(&Args::parse("")).unwrap();
        let mut grid = CellGrid::new(0.5, 1_000_000, true);
        let mut class2 = 0;
        pointcloud::stream_file(&path, None, 0.0, "", 1.0, &|_| {}, &mut |s| {
            if s.class == Some(2) {
                class2 += 1;
            }
            grid.add(s.xyz, None, k.wanted(s.class));
            true
        })
        .unwrap();
        assert!(grid.kept().is_empty(), "no point is class 2 or 9");
        assert!(k.filter(class2), "no class 2: the filter takes over");
        let lows: Vec<P3> = grid.lowest().into_iter().map(|(p, _): FromEdition| p).collect();
        let mask = grondfilter::ground(&lows, &Smrf { slope: 0.3, ..Smrf::default() }).unwrap();
        let ground: Vec<P3> = lows.iter().zip(&mask).filter(|(_, g)| **g).map(|(p, _)| *p).collect();
        let keep = grondfilter::without_spikes(&ground, 0.5, grondfilter::SPIKE);
        let ground: Vec<P3> = ground.into_iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| p).collect();
        let g = dunnen::greedy_tin(&ground, 0.10, 200_000, 2.0).unwrap();
        let faces: Vec<[P3; 3]> = g.triangles.iter().map(|t| t.map(|i| g.points[i])).collect();
        let tin = terrein::Tin::from_faces(&faces).unwrap();
        let (x0, y0) = (105_400.0, 425_300.0);
        let truth = |x: f64, y: f64| 0.8 + 0.01 * (x - x0) + 0.3 * ((x - x0) / 12.0).sin() * ((y - y0) / 9.0).cos();
        let off: Vec<(f64, P3)> = tin.points.iter().map(|p| ((p[2] - truth(p[0], p[1])).abs(), *p)).collect();
        let worst = off.iter().cloned().fold((0.0, [0.0; 3]), |a, b| if b.0 > a.0 { b } else { a });
        assert!(worst.0 < 0.45, "a TIN vertex lies {:.2} m off the ground: {:?}", worst.0, worst.1);
        let wall = |p: &P3| {
            let (x, y) = (p[0] - x0, p[1] - y0);
            (x > 29.5 && x < 50.5 && y > 19.5 && y < 35.5) && !(x > 30.5 && x < 49.5 && y > 20.5 && y < 34.5)
        };
        let open: Vec<&(f64, P3)> = off.iter().filter(|o| !wall(&o.1)).collect();
        let close = open.iter().filter(|o| o.0 < 0.1).count() as f64 / open.len() as f64;
        assert!(close > 0.98, "{close}");
        assert!(tin.points.len() < ground.len() / 2, "{} of {}", tin.points.len(), ground.len());
        assert_eq!(tin.height([x0 + 40.0, y0 + 27.5]), None);
        let z = tin.height([x0 + 10.0, y0 + 10.0]).unwrap();
        assert!((z - truth(x0 + 10.0, y0 + 10.0)).abs() < 0.15);
        let z = tin.height([x0 + 65.0, y0 + 12.0]).unwrap();
        assert!((z - truth(x0 + 65.0, y0 + 12.0)).abs() < 0.2, "{z}");
    }

    #[test]
    fn classes_and_the_filter() {
        let k = Klassen::Lijst(vec![2, 9]);
        assert!(k.wanted(Some(2)) && k.wanted(Some(9)) && !k.wanted(Some(6)) && !k.wanted(None));
        assert!(!k.filter(0) && !k.filter(10));
        assert!(!Klassen::Lijst(vec![9]).filter(0));
        assert!(Klassen::Auto.filter(10));
        assert!(noise(Some(7)) && noise(Some(18)) && !noise(Some(2)) && !noise(None));
    }
}
