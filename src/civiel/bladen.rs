use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, TableOperation, XDataValue, XRecordEntry, XRecordValue};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};

use super::afgeleid::{self, Source};
use super::as_profiel::{self, design_z, Alignment, Pvi, Seg};
use super::stationing::Stationing;
use super::{api, nice_step, record, CivielOptions, Ctx, Maaiveld, Out};
use crate::bridge;
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::nlcs::{Element, LayerSpec};
use crate::lang::{tr, DecimalMark};
use crate::tekenblad::{self, SheetInfo};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub name: &'static str,
    pub w: f64,
    pub h: f64,
}

pub const PAPERS: [Paper; 4] = [
    Paper { name: "A0", w: 1189.0, h: 841.0 },
    Paper { name: "A1", w: 841.0, h: 594.0 },
    Paper { name: "A2", w: 594.0, h: 420.0 },
    Paper { name: "A3", w: 420.0, h: 297.0 },
];

impl Paper {
    pub fn parse(s: &str) -> Option<Paper> {
        PAPERS.iter().copied().find(|p| p.name.eq_ignore_ascii_case(s.trim()))
    }

    pub fn column(&self) -> f64 {
        if self.w < 500.0 {
            125.0
        } else {
            185.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub fn w(&self) -> f64 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f64 {
        self.y1 - self.y0
    }
    pub fn centre(&self) -> XY {
        [(self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SheetLayout {
    pub plan: Rect,
    pub profile: Rect,
    pub column: Rect,
}

const VIEW_TITLE: f64 = 9.0;

pub fn sheet_layout(p: &Paper) -> SheetLayout {
    let (fx0, fy0, fx1, fy1) = (20.0, 10.0, p.w - 10.0, p.h - 10.0);
    let cx0 = fx1 - p.column();
    let split = fy0 + (fy1 - fy0) * if p.w < 500.0 { 0.5 } else { 0.44 };
    SheetLayout {
        plan: Rect { x0: fx0 + 5.0, y0: split + 5.0, x1: cx0 - 5.0, y1: fy1 - 5.0 - VIEW_TITLE },
        profile: Rect { x0: fx0 + 5.0, y0: fy0 + 5.0, x1: cx0 - 5.0, y1: split - 5.0 - VIEW_TITLE },
        column: Rect { x0: cx0, y0: fy0, x1: fx1, y1: fy1 },
    }
}

impl SheetLayout {
    pub fn with_profile_height(mut self, mm: f64) -> SheetLayout {
        let h = mm.clamp(10.0, self.profile.h());
        self.profile.y1 = self.profile.y0 + h;
        self.plan.y0 = self.profile.y1 + VIEW_TITLE + 5.0;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Alignement,
    Helling,
    Ontwerp,
    Maaiveld,
    Stationering,
}

impl Row {
    fn title(self) -> &'static str {
        match self {
            Row::Alignement => tr("Alignement", "Alignment"),
            Row::Helling => tr("Helling / boog", "Grade / curve"),
            Row::Ontwerp => tr("Ontwerp (m NAP)", "Design (m)"),
            Row::Maaiveld => tr("Maaiveld (m NAP)", "Ground (m)"),
            Row::Stationering => tr("Stationering", "Station"),
        }
    }

    fn mm(self) -> f64 {
        match self {
            Row::Alignement => 7.0,
            Row::Helling => 8.0,
            Row::Ontwerp | Row::Maaiveld => 12.0,
            Row::Stationering => 14.0,
        }
    }
}

fn rows(design: bool) -> Vec<Row> {
    if design {
        vec![Row::Alignement, Row::Helling, Row::Ontwerp, Row::Maaiveld, Row::Stationering]
    } else {
        vec![Row::Alignement, Row::Maaiveld, Row::Stationering]
    }
}

const HEADER_MM: f64 = 34.0;
const TITLE_MM: f64 = 16.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub s0: f64,
    pub s1: f64,
    pub angle: f64,
    pub centre: XY,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub w: f64,
    pub h: f64,
    pub overlap: f64,
    pub max_len: f64,
    pub round: f64,
    pub stations: Stationing,
}

const SIDE: f64 = 0.12;
const END: f64 = 0.02;

fn window(al: &Alignment, a: f64, b: f64, fr: &Frame) -> (Span, f64, f64) {
    let len = al.length();
    let (lo, hi) = ((a - fr.overlap / 2.0).max(0.0), (b + fr.overlap / 2.0).min(len));
    let (pa, da) = al.at(a);
    let (pb, _) = al.at(b);
    let chord = [pb[0] - pa[0], pb[1] - pa[1]];
    let angle = if chord[0].hypot(chord[1]) > fr.w * 1e-6 { chord[1].atan2(chord[0]) } else { da };
    let (c, s) = (angle.cos(), angle.sin());
    let n = (((hi - lo) / (fr.w / 400.0)).ceil() as usize).clamp(8, 4000);
    let mut ext = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for i in 0..=n {
        let (p, _) = al.at(lo + (hi - lo) * i as f64 / n as f64);
        let (u, v) = (p[0] * c + p[1] * s, -p[0] * s + p[1] * c);
        ext = [ext[0].min(u), ext[1].min(v), ext[2].max(u), ext[3].max(v)];
    }
    let (um, vm) = ((ext[0] + ext[2]) / 2.0, (ext[1] + ext[3]) / 2.0);
    let centre = [um * c - vm * s, um * s + vm * c];
    (Span { s0: a, s1: b, angle, centre }, ext[2] - ext[0], ext[3] - ext[1])
}

fn fits(al: &Alignment, a: f64, b: f64, fr: &Frame) -> bool {
    let (_, along, across) = window(al, a, b, fr);
    let eps = fr.w * 1e-9;
    along <= fr.w * (1.0 - 2.0 * END) + eps && across <= fr.h * (1.0 - 2.0 * SIDE) + eps
}

fn plan_window(sp: &Span, fr: &Frame) -> tekenblad::Window {
    let (hw, hh) = (fr.w / 2.0, fr.h / 2.0);
    [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]].map(|c| add(sp.centre, rotate(c, sp.angle)))
}

pub fn divide(al: &Alignment, fr: &Frame) -> Vec<Span> {
    let len = al.length();
    let tol = (fr.w / 4000.0).max(1e-9);
    let longest = fr.max_len.min(fr.w * (1.0 - 2.0 * END) - fr.overlap).max(tol * 20.0);
    let rounded = |b: f64, a: f64| -> f64 {
        if fr.round <= 0.0 {
            return b;
        }
        let r = fr.stations.round_before(b, fr.round);
        if r > a + fr.round.min(longest / 4.0) {
            r
        } else {
            b
        }
    };
    let mut cuts = vec![0.0];
    let mut a = 0.0;
    while len - a > tol {
        let hi = (len - a).min(longest);
        let d = if fits(al, a, a + hi, fr) {
            hi
        } else {
            let (mut lo, mut up) = (0.0, hi);
            while up - lo > tol {
                let mid = (lo + up) / 2.0;
                if fits(al, a, a + mid, fr) {
                    lo = mid
                } else {
                    up = mid
                }
            }
            if lo < tol * 20.0 {
                (longest / 10.0).min(len - a)
            } else {
                lo
            }
        };
        let mut b = a + d;
        if len - b > tol {
            b = rounded(b, a);
        } else {
            b = len;
        }
        cuts.push(b);
        a = b;
    }
    let n = cuts.len() - 1;
    if n > 1 {
        let mut even = vec![0.0];
        for i in 1..n {
            let b = len * i as f64 / n as f64;
            let b = if fr.round > 0.0 { fr.stations.nearest_round(b, fr.round) } else { b };
            even.push(b);
        }
        even.push(len);
        let ok = even.windows(2).all(|w| w[1] - w[0] > tol && w[1] - w[0] <= longest + tol && fits(al, w[0], w[1], fr));
        if ok {
            cuts = even;
        }
    }
    cuts.windows(2).map(|w| window(al, w[0], w[1], fr).0).collect()
}

pub struct Samples {
    pub s: Vec<f64>,
    pub z: Vec<Option<f64>>,
}

impl Samples {
    pub fn at(&self, s: f64) -> Option<f64> {
        let i = self.s.partition_point(|x| *x < s);
        if i < self.s.len() && (self.s[i] - s).abs() < 1e-9 {
            return self.z[i];
        }
        if i == 0 || i >= self.s.len() {
            return None;
        }
        let (a, b) = (self.z[i - 1]?, self.z[i]?);
        let t = (s - self.s[i - 1]) / (self.s[i] - self.s[i - 1]);
        Some(a + (b - a) * t)
    }
}

fn sample(al: &Alignment, ground: &mut Maaiveld, step: f64, f: f64) -> Samples {
    let len = al.length();
    let mut s: Vec<f64> = Vec::new();
    let mut x = 0.0;
    while x < len {
        s.push(x);
        x += step;
    }
    s.push(len);
    s.extend(al.marks().into_iter().map(|m| m.s));
    s.sort_by(f64::total_cmp);
    s.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let z = s.iter().map(|d| ground.height(al.at(*d).0, f)).collect();
    Samples { s, z }
}

fn height_range(samples: &Samples, design: Option<&[Pvi]>, s0: f64, s1: f64, f: f64) -> Option<(f64, f64)> {
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    let mut eat = |z: f64| {
        lo = lo.min(z);
        hi = hi.max(z);
    };
    for (s, z) in samples.s.iter().zip(&samples.z) {
        if *s >= s0 - 1e-9 && *s <= s1 + 1e-9 {
            if let Some(z) = z {
                eat(*z);
            }
        }
    }
    if let Some(p) = design {
        let (d0, d1) = (p[0].s * f, p[p.len() - 1].s * f);
        let n = 64;
        for i in 0..=n {
            let s = s0 + (s1 - s0) * i as f64 / n as f64;
            if s >= d0 && s <= d1 {
                eat(design_z(p, s / f));
            }
        }
        for v in p.iter().filter(|v| v.s * f >= s0 && v.s * f <= s1) {
            eat(v.z);
        }
    }
    (lo <= hi).then_some((lo, hi))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vertical {
    pub v: f64,
    pub step: f64,
    pub ranges: Vec<(f64, f64)>,
    pub fits: bool,
}

pub fn fit_vertical(ranges: &[Option<(f64, f64)>], avail_mm: f64, scale: f64, wanted: f64) -> Vertical {
    let wanted = wanted.max(1.0);
    let mut candidates = vec![wanted];
    candidates.extend([100.0, 50.0, 25.0, 20.0, 10.0, 5.0, 4.0, 2.0, 1.0].into_iter().filter(|v| *v < wanted - 1e-9));
    let try_v = |v: f64| -> (f64, Vec<(f64, f64)>, bool) {
        let mm = v * 1000.0 / scale;
        let step = nice_step(8.0 / mm);
        let (head, foot) = (6.0 / mm, 2.0 / mm);
        let mut ok = true;
        let out = ranges
            .iter()
            .map(|r| {
                let (lo, hi) = r.unwrap_or((0.0, 1.0));
                let base = ((lo - foot) / step).floor() * step;
                let top = (((hi + head) / step).ceil() * step).max(base + 2.0 * step);
                if (top - base) * mm > avail_mm + 1e-9 {
                    ok = false;
                }
                (base, top)
            })
            .collect();
        (step, out, ok)
    };
    for v in &candidates {
        let (step, out, ok) = try_v(*v);
        if ok {
            return Vertical { v: *v, step, ranges: out, fits: true };
        }
    }
    let (step, out, _) = try_v(1.0);
    Vertical { v: 1.0, step, ranges: out, fits: false }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub axis: Option<Handle>,
    pub paper: Paper,
    pub scale: f64,
    pub exaggeration: f64,
    pub overlap: Option<f64>,
    pub project: Option<String>,
    pub subject: Option<String>,
    pub number: Option<String>,
}

pub fn parse_scale(s: &str) -> Option<f64> {
    let t = s.trim().replace(',', ".");
    let n = match t.split_once([':', '/']) {
        Some((a, b)) => b.trim().parse::<f64>().ok()? / a.trim().parse::<f64>().ok()?,
        None => t.parse::<f64>().ok()?,
    };
    (n.is_finite() && n >= 1.0).then_some(n)
}

pub fn layout_name(axis: &str, paper: &str, n: usize) -> String {
    let clean: String = axis.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    let clean = clean.trim_matches('_');
    format!("{}_{paper}_blad_{n:02}", if clean.is_empty() { "As" } else { clean })
}

struct BackToModel;

impl Drop for BackToModel {
    fn drop(&mut self) {
        let _ = bridge::with_writes_held(|| bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() }));
    }
}

const SHEETS_RECORD: &str = "BLADEN";

#[derive(Clone, Debug, PartialEq)]
struct Listed {
    name: String,
    layout: String,
    paper: String,
    axis: Option<Handle>,
}

impl Listed {
    fn read(line: &str) -> Option<Listed> {
        let mut p = line.split('\t');
        let name = p.next()?;
        let layout = p.next()?;
        let paper = p.next().unwrap_or("A1");
        let axis = match p.next() {
            Some(h) => Some(api::parse_handle(h).ok()?),
            None => None,
        };
        if p.next().is_some() || [name, layout, paper].iter().any(|v| v.trim().is_empty() || *v == "-" || v.contains(['\n', '\r'])) {
            return None;
        }
        Some(Listed { name: name.into(), layout: layout.into(), paper: paper.into(), axis })
    }

    fn with_axis(mut self) -> Self {
        self.axis = self.axis.or_else(|| afgeleid::axis_of(afgeleid::SHEETS, &indexed(&format!("{} {}", self.name, self.paper))));
        self
    }

    fn line(&self) -> String {
        let axis = self.axis.map(|h| format!("\t{}", api::handle_text(h))).unwrap_or_default();
        format!("{}\t{}\t{}{axis}", self.name, self.layout, self.paper)
    }

    fn is_set_of(&self, name: &str, paper: &str) -> bool {
        self.paper == paper && same_name(&self.name, name)
    }
}

fn or_unnamed(name: &str) -> &str {
    if name.is_empty() { "As" } else { name }
}

fn same_name(a: &str, b: &str) -> bool {
    let layout = |name: &str| layout_name(name, "", 1).to_lowercase();
    layout(a) == layout(b)
}

fn own_name(base: &str, before: &str, paper: &str, axis: Handle, listed: &[Listed]) -> String {
    let drawn_for = lines_drawn_for(listed);
    let of_another = |name: &str, on_this_paper: bool| {
        listed.iter().zip(&drawn_for).any(|(l, line)| line.is_some_and(|line| line != axis) && same_name(&l.name, name) && (!on_this_paper || l.paper == paper))
    };
    let numbered = |name: &str| name.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.strip_prefix(' ').is_some_and(|n| n.parse::<usize>().is_ok()));
    let mut own: Vec<&Listed> = listed.iter().zip(&drawn_for).filter(|(l, line)| **line == Some(axis) && (numbered(&l.name) || l.name == before)).map(|(l, _)| l).collect();
    own.sort_by_key(|l| l.paper != paper);
    let kept = own.iter().map(|l| l.name.clone()).find(|name| !of_another(name, true));
    let mut names = (1..=listed.len() + 1).map(|n| if n == 1 { base.to_string() } else { format!("{base} {n}") });
    kept.or_else(|| names.find(|name| !of_another(name, false))).unwrap_or_else(|| base.to_string())
}

fn lines_drawn_for(listed: &[Listed]) -> Vec<Option<Handle>> {
    let mut known: HashMap<Handle, Option<Handle>> = HashMap::new();
    listed.iter().map(|l| *known.entry(l.axis?).or_insert_with_key(|h| line_drawn_for(*h))).collect()
}

fn line_drawn_for(h: Handle) -> Option<Handle> {
    let e = bridge::entities(&[h]).ok()?.into_iter().flatten().next()?;
    as_profiel::axis_meant(&CadDocument::new(), &e).ok().flatten().map(|(_, h, _)| h)
}

pub(crate) fn any() -> bool {
    matches!(sheets_read(), Ok(Some(listed)) if !listed.is_empty())
}

fn sheets_read() -> Result<Option<Vec<Listed>>, String> {
    let path = vec!["OPENINFRA".to_string()];
    let entries = match bridge::request(PluginRequest::ReadXRecord { dictionary_path: path, name: SHEETS_RECORD.into() })? {
        PluginResponse::XRecordEntries(Ok(entries)) => entries,
        PluginResponse::XRecordEntries(Err(e)) if e == "dictionary \"OPENINFRA\" does not exist" || e == format!("XRecord {SHEETS_RECORD:?} does not exist") => return Ok(None),
        PluginResponse::XRecordEntries(Err(e)) => return Err(e),
        other => return Err(format!("{SHEETS_RECORD}: {other:?}")),
    };
    let invalid = || tr("Ongeldig bladregister.", "Invalid sheet register.").to_string();
    let mut rows = Vec::new();
    for entry in entries {
        let XRecordValue::String(text) = entry.value else { return Err(invalid()) };
        if text == "-\t-\t-" { continue; }
        let row = Listed::read(&text).ok_or_else(invalid)?;
        if row.layout.eq_ignore_ascii_case("Model") {
            return Err(invalid());
        }
        rows.push(row);
    }
    Ok(Some(rows))
}

fn sheets_write(rows: &[Listed], existing: bool) -> Result<(), String> {
    let dictionary_path = vec!["OPENINFRA".to_string()];
    let name = SHEETS_RECORD.into();
    let entries = rows.iter().map(|row| XRecordEntry::string(1, row.line())).collect();
    let request = if existing {
        PluginRequest::UpdateXRecord { dictionary_path, name, entries }
    } else {
        PluginRequest::CreateXRecord { dictionary_path, name, entries }
    };
    match bridge::request(request)? {
        PluginResponse::XRecordUpdateResult(r) | PluginResponse::XRecordCreateResult(r) => r.map(drop),
        other => Err(format!("{SHEETS_RECORD}: {other:?}")),
    }
}

enum PublicationError {
    Refused(String),
    Uncertain(String),
}

fn visit_layout(layout: &str, tagged: bool, mut visit: impl FnMut(EntityType) -> Result<(), String>) -> Result<(), String> {
    let mut query = serde_json::json!({"layout": layout, "limit": 500});
    if tagged { query["xdata_app"] = bridge::XDATA_APP.into(); }
    let mut offset = 0u64;
    let mut total = None;
    let mut owner = None;
    let invalid = || format!("{} {layout}", tr("Onvolledige bladgegevens:", "Incomplete layout data:"));
    loop {
        query["offset"] = offset.into();
        let page = bridge::query_page(&query).map_err(|e| format!("layout {layout}: {e}"))?;
        let end = offset + page.entities.len() as u64;
        if total.replace(page.count).is_some_and(|n| n != page.count) || end > page.count
            || page.next_offset != (end < page.count).then_some(end) || (end == offset && end < page.count) {
            return Err(invalid());
        }
        for entity in page.entities {
            let block = entity.common().owner_handle;
            if block == Handle::NULL || owner.replace(block).is_some_and(|b| b != block) {
                return Err(invalid());
            }
            visit(entity)?;
        }
        if end == page.count { return Ok(()); }
        offset = end;
    }
}

fn old_paper(
    set: &str, old: &[Listed], drawn: &[(String, Vec<Handle>)],
) -> Result<Vec<(Handle, String)>, String> {
    use std::collections::HashSet;
    let invalid = |layout: &str| format!("{} {layout}", tr("Controleer het blad:", "Check sheet:"));
    let mut index: HashSet<_> = indexed(set).into_iter().collect();
    visit_layout("Model", true, |e| {
        if crate::object_data::value(&e, "bladen") == Some(set) && !index.remove(&e.common().handle) {
            return Err(invalid(set));
        }
        Ok(())
    })?;
    let unseen: Vec<_> = index.into_iter().collect();
    if bridge::entities(&unseen)?.iter().any(Option::is_some) { return Err(invalid(set)); }

    let mut remove = Vec::new();
    for (layout, handles) in drawn {
        let mut added: HashSet<_> = handles.iter().copied().collect();
        if added.is_empty() || added.len() != handles.len() { return Err(invalid(layout)); }
        let previous = old.iter().any(|row| &row.layout == layout);
        visit_layout(layout, true, |e| {
            if crate::object_data::value(&e, "bladen") == Some(set) && !added.remove(&e.common().handle) {
                if !previous { return Err(invalid(layout)); }
                remove.push((e.common().handle, e.common().layer.clone()));
            }
            Ok(())
        })?;
        if !added.is_empty() { return Err(invalid(layout)); }
    }
    for layout in old.iter().map(|row| &row.layout) {
        if drawn.iter().any(|(name, _)| name == layout) { continue; }
        visit_layout(layout, false, |e| {
            let own = crate::object_data::value(&e, "bladen") == Some(set) || matches!(&e, EntityType::Viewport(v) if v.id == 1);
            if own { Ok(()) } else { Err(invalid(layout)) }
        })?;
    }
    Ok(remove)
}

fn layouts_still_there(rows: Vec<Listed>) -> Result<Vec<Listed>, String> {
    let _back = BackToModel;
    let mut there = Vec::new();
    for row in rows {
        match bridge::change_table(TableOperation::LayoutSetCurrent { name: row.layout.clone() }) {
            Ok(_) => there.push(row),
            Err(e) if e.ends_with("does not exist") => {}
            Err(e) => return Err(format!("layout {}: {e}", row.layout)),
        }
    }
    Ok(there)
}

fn shares_a_layout(row: &Listed, rows: &[Listed]) -> bool {
    rows.iter().filter(|other| other.layout.eq_ignore_ascii_case(&row.layout)).count() > 1
}

fn discard_empty_layout(id: Handle, name: String) -> Result<(), String> {
    let _back = BackToModel;
    if bridge::change_table(TableOperation::LayoutSetCurrent { name: name.clone() })? != id {
        return Err(name);
    }
    visit_layout(&name, false, |e| match e {
        EntityType::Viewport(v) if v.id == 1 => Ok(()),
        _ => Err(name.clone()),
    })?;
    bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() })?;
    bridge::change_table(TableOperation::LayoutDelete { name }).map(drop)
}

fn replace_set(
    model: Sheets, axis: Handle, name: &str, paper: &str, count: usize, before: Option<Vec<Listed>>,
    mut draw: impl FnMut(usize, &str, bool) -> Result<Vec<Handle>, String>,
) -> Result<(Vec<Handle>, Vec<String>), String> {
    let label = crate::lang::tr_format!("Bladen {name}", "Sheets {name}");
    if count == 0 || name.is_empty() || name == "-" || name.contains(['\t', '\n', '\r']) {
        return Err(tr("Ongeldige bladenset.", "Invalid sheet set.").into());
    }
    let set = format!("{name} {paper}");
    let undo = tr("Controleer de tekening en maak zo nodig de bladenstap ongedaan.", "Check the drawing and undo the Sheets step if needed.");
    bridge::with_import_undo(&label, || {
        if sheets_read()? != before {
            return Err(tr("Het bladregister is gewijzigd.", "The sheet register changed.").into());
        }
        let (old, mut next): (Vec<_>, Vec<_>) = before.iter().flatten().cloned()
            .partition(|row| row.is_set_of(name, paper));
        let layouts: Vec<_> = (1..=count).map(|i| layout_name(name, paper, i)).collect();
        let expected: std::collections::HashSet<_> = (1..=count.max(old.len())).map(|i| layout_name(name, paper, i)).collect();
        if old.iter().any(|row| !expected.contains(&row.layout) || row.axis.is_some_and(|h| h != axis && line_drawn_for(h) != Some(axis)))
            || next.iter().any(|row| layouts.iter().any(|n| n.eq_ignore_ascii_case(&row.layout))) {
            return Err(tr("Controleer het bladregister.", "Check the sheet register.").into());
        }
        let old = layouts_still_there(old)?;
        if let Some(row) = old.iter().find(|row| shares_a_layout(row, &old)) {
            return Err(crate::lang::tr_format!(
                "Blad {} staat in deze tekening bij twee bladensets. Verwijder het tabblad en maak de bladen opnieuw.",
                "Sheet {} belongs to two sheet sets in this drawing. Delete its tab and make the sheets again.",
                row.layout
            ));
        }
        let mut created = Vec::new();
        let mut drawn = Vec::new();
        let mut discard = true;
        let mut checking = false;
        let result: Result<_, String> = (|| {
            let _back = BackToModel;
            for (i, layout) in layouts.iter().enumerate() {
                let fresh = !old.iter().any(|row| &row.layout == layout);
                if fresh {
                    let id = bridge::change_table(TableOperation::LayoutCreate { name: layout.clone() }).map_err(|e| format!("layout {layout}: {e}"))?;
                    created.push((id, layout.clone()));
                }
                drawn.push((layout.clone(), draw(i, layout, fresh)?));
                next.push(Listed { name: name.into(), layout: layout.clone(), paper: paper.into(), axis: Some(axis) });
            }
            bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() })?;
            checking = true;
            let originals = old_paper(&set, &old, &drawn)?;
            checking = false;
            let handles = replace_and_publish(model, &set, &label, axis, || {
                use PublicationError::*;
                bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() }).map_err(Refused)?;
                if sheets_read().map_err(Refused)? != before {
                    return Err(Refused(tr("Het bladregister is gewijzigd.", "The sheet register changed.").into()));
                }
                if let Err(error) = sheets_write(&next, before.is_some()) {
                    match sheets_read() {
                        Ok(current) if current == before => return Err(Refused(error)),
                        Ok(Some(current)) if current == next => {}
                        _ => {
                            discard = false;
                            return Err(Uncertain(error));
                        }
                    }
                }
                discard = false;
                Ok(())
            })?;
            if indexed(&set) != handles {
                return Err(tr("Controleer de bladindex.", "Check the sheet index.").into());
            }
            bridge::remove_replaced(&label, &originals)?;
            for layout in old.into_iter().map(|row| row.layout) {
                if !layouts.contains(&layout) {
                    bridge::change_table(TableOperation::LayoutDelete { name: layout })?;
                }
            }
            Ok(handles)
        })();
        match result {
            Ok(handles) => Ok((handles, layouts)),
            Err(error) => {
                let mut incomplete = !discard;
                if discard {
                    let added: Vec<_> = drawn.into_iter().flat_map(|(_, h)| h).collect();
                    incomplete = bridge::take_back_whole(&label, &added).is_err();
                    for (id, name) in created {
                        if checking || incomplete || discard_empty_layout(id, name).is_err() {
                            incomplete = true;
                            break;
                        }
                    }
                }
                if incomplete {
                    let partial = tr("De tekening kan gedeeltelijk zijn gewijzigd.", "The drawing may contain partial changes.");
                    return Err(format!("{error} {partial} {undo}"));
                }
                Err(format!("{error} {undo}"))
            }
        }
    })
}

pub(crate) fn aligned(mut t: EntityType, h: TextHorizontalAlignment, v: TextVerticalAlignment) -> EntityType {
    if let EntityType::Text(tx) = &mut t {
        tx.horizontal_alignment = h;
        tx.vertical_alignment = v;
    }
    t
}

fn rotate(p: XY, a: f64) -> XY {
    let (c, s) = (a.cos(), a.sin());
    [p[0] * c - p[1] * s, p[0] * s + p[1] * c]
}

fn add(a: XY, b: XY) -> XY {
    [a[0] + b[0], a[1] + b[1]]
}

fn scaled(a: XY, k: f64) -> XY {
    [a[0] * k, a[1] * k]
}

fn st(al: &Alignment, s: f64, f: f64) -> String {
    al.stationing(f).shown(s / f)
}

struct Sheets {
    out: Out,
    mark: ExtendedDataRecord,
}

fn indexed(set: &str) -> Vec<Handle> {
    bridge::index_read().into_iter().filter(|(kind, key, _)| kind == "bladen" && key == set).flat_map(|(_, _, h)| h).collect()
}

fn profiles_extent(set: &str) -> Result<Option<[f64; 4]>, String> {
    let mut extent: Option<[f64; 4]> = None;
    for chunk in indexed(set).chunks(500) {
        for e in bridge::entities(chunk)?.into_iter().flatten().filter(|e| super::data_value(e, "bladprofiel").is_some()) {
            let EntityType::LwPolyline(frame) = e else { continue };
            for v in &frame.vertices {
                let (x, y) = (v.location.x, v.location.y);
                let b = extent.unwrap_or([x, y, x, y]);
                extent = Some([b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]);
            }
        }
    }
    Ok(extent)
}

fn place_again(earlier: [f64; 4], size: [f64; 2], above_frame: f64, windows: [f64; 4], tolerance: f64) -> Option<XY> {
    let (left, top) = (earlier[0], earlier[3] + above_frame);
    let bottom = top - size[1];
    let fits = bottom >= earlier[1] - tolerance;
    let clear = left >= windows[2] || left + size[0] <= windows[0] || bottom >= windows[3] || top <= windows[1];
    (fits && clear).then_some([left, bottom])
}

#[cfg(test)]
fn replace_model(model: Sheets, set: &str, label: &str, axis: Handle) -> Result<Vec<Handle>, String> {
    replace_and_publish(model, set, label, axis, || Ok(()))
}

fn replace_and_publish(model: Sheets, set: &str, label: &str, axis: Handle, publish: impl FnOnce() -> Result<(), PublicationError>) -> Result<Vec<Handle>, String> {
    let space = bridge::owner(axis)?;
    bridge::with_writes_held(|| {
        bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() })?;
        bridge::with_import_undo(label, || {
            let originals: Vec<(Handle, String)> = bridge::entities_together(&indexed(set))?.into_iter().flatten().map(|e| (e.common().handle, e.common().layer.clone())).collect();
            let elsewhere = tr(
                "OCS zette de bladen niet in de modelruimte, waar de as staat (wordt er een blok bewerkt?). Sluit de blokbewerker en probeer het opnieuw.",
                "OCS did not put the sheets in model space, where the alignment is (is a block being edited?). Close the block editor and try again.",
            );
            let placed = bridge::replace_in(label, model.out.into_entities(), &originals, space, elsewhere, |handles| match publish() {
                Ok(()) => Ok(()),
                Err(PublicationError::Refused(e)) => {
                    bridge::take_back_whole(label, handles)?;
                    Err(e)
                }
                Err(PublicationError::Uncertain(e)) => Err(e),
            })?;
            let mut index = placed.handles.clone();
            if placed.originals_removed.is_err() {
                index.extend(originals.iter().map(|(h, _)| *h));
            }
            bridge::index_add("bladen", set, &index, true);
            placed.originals_removed.map(|()| placed.handles)
        })
    })
}

fn write_sheet(paper: Sheets, label: &str, layout: &str) -> Result<Vec<Handle>, String> {
    bridge::with_writes_held(|| {
        bridge::change_table(TableOperation::LayoutSetCurrent { name: layout.into() }).map_err(|e| format!("layout {layout}: {e}"))?;
        paper.out.append(label)
    })
}

impl Sheets {
    fn new(set: &str) -> Sheets {
        Sheets { out: Out::default(), mark: record(&[("bladen", set.to_string())]) }
    }

    fn on_ground(set: &str, ground: &Maaiveld) -> Sheets {
        let [source, place] = ground.recorded();
        Sheets { out: Out::default(), mark: record(&[("bladen", set.to_string()), source, place]) }
    }

    fn put(&mut self, spec: &LayerSpec, e: impl IntoIterator<Item = EntityType>) {
        let mark = &self.mark;
        self.out.put(
            spec,
            e.into_iter().map(|mut x| {
                let ed = &mut x.common_mut().extended_data;
                match ed.remove_record(bridge::XDATA_APP) {
                    None => ed.add_record(mark.clone()),
                    Some(mut r) => {
                        if !r.values.iter().any(|v| matches!(v, XDataValue::String(s) if s.starts_with("bladen="))) {
                            r.values.extend(mark.values.iter().cloned());
                        }
                        ed.add_record(r);
                    }
                }
                x
            }),
        );
    }
}

struct View {
    s0: f64,
    s1: f64,
    base: f64,
    top: f64,
    org: XY,
    size: [f64; 2],
}

fn sheet_inputs<'a>(
    entities: impl Iterator<Item = (u64, &'a [u8])>, axes: &[Handle],
) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let selected: std::collections::HashSet<_> = axes.iter().map(|h| h.value()).collect();
    let mut doc = ocs_plugin_api::host::codec::CadDocument::new();
    for (handle, data) in entities {
        let entity = bridge::entity_in(data).ok_or_else(|| crate::lang::tr_format!("object {handle:X} is niet te lezen", "object {handle:X} cannot be read"))?;
        let xdata = &entity.common().extended_data;
        if selected.contains(&handle) || super::terrein::terrain_status(&entity).is_some()
            || xdata.get_record(bridge::XDATA_APP).is_some() || xdata.get_record(crate::identity::APP).is_some() {
            bridge::adopt(&mut doc, entity);
        }
    }
    Ok(doc)
}

fn sheet_document(axis: Option<Handle>) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    if let Some(reader) = bridge::view_reader() {
        if let Some(view) = reader.payload() {
            let axes = match axis { Some(h) => vec![h], None => bridge::selection()? };
            return sheet_inputs(view.entities.iter().map(|e| (e.handle, e.data.as_slice())), &axes);
        }
    }
    super::document(&["tin", "as", "ontwerpprofiel"], &axis.into_iter().collect::<Vec<_>>())
}

pub fn create(opt: &CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    bridge::as_one_step(tr("Bladen", "Sheets"), || create_in_step(opt, req, progress))
}

fn create_in_step(opt: &CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let mut opt = opt.clone();
    opt.nlcs.scale = req.scale;
    let mut ctx = Ctx::new(&opt)?;
    let (f, k) = (ctx.f, ctx.k);
    let doc = sheet_document(req.axis)?;
    let (al, axis, _) = as_profiel::axis(&doc, req.axis)?;
    let register = sheets_read()?;
    let listed: Vec<_> = register.iter().flatten().cloned().map(Listed::with_axis).collect();
    let before = doc.get_entity(axis).and_then(|e| super::data_value(e, "as")).unwrap_or_default();
    let name = own_name(or_unnamed(&al.name), or_unnamed(&before), req.paper.name, axis, &listed);
    let design: Option<Vec<Pvi>> = super::corridor::profile_of(&doc, axis, &al.name)?;
    let lay = sheet_layout(&req.paper);
    let rows = rows(design.is_some());
    let bands_mm: f64 = rows.iter().map(|r| r.mm()).sum();
    let graph_mm = lay.profile.w() - HEADER_MM - 6.0;
    let overlap = req.overlap.map(|m| m.max(0.0) * f).unwrap_or(20.0 * k);
    let frame = Frame {
        w: lay.plan.w() * k,
        h: lay.plan.h() * k,
        overlap,
        max_len: graph_mm * k,
        round: nice_step(10.0 * req.scale / 1000.0) * f,
        stations: al.stationing(f),
    };
    let spans = divide(&al, &frame);
    let n = spans.len();
    if n > 99 {
        return Err(crate::lang::tr_format!("{n} bladen is te veel: kies een kleinere schaal of een groter formaat", "{n} sheets is too many: choose a smaller scale or a larger paper size"));
    }
    progress(crate::lang::tr_format!("{name}: {n} bladen {} 1:{}; hoogtes langs de as …", "{name}: {n} sheets {} 1:{}; heights along the alignment …", req.paper.name, req.scale));
    let set = format!("{name} {}", req.paper.name);
    ctx.opt.grond = ctx.opt.grond.or_else(|| super::graaf::ahn_asked_for_long_section(axis));
    let replaced = super::LaidOn::indexed("bladen", &set)?;
    let along = super::graaf::laid_along(axis)?;
    let terrains = super::levering::Terrains::of(&doc);
    let mut ground = Maaiveld::find_again(&ctx, &terrains, &along.or(replaced.clone()))?;
    let samples = sample(&al, &mut ground, opt.step.max(0.25) * f, f);
    if samples.z.iter().all(Option::is_none) {
        return Err(ground.error().unwrap_or_else(|| crate::lang::tr_format!("geen hoogtes langs de as ({})", "no heights along the alignment ({})", ground.label())));
    }
    ground.confirm()?;
    let mut drawn_from = vec![Source::Axis(axis), Source::Profile(axis)];
    if ctx.opt.grond != Some(super::GivenGround::Ahn) {
        drawn_from.push(Source::Ground { axis, span: (0.0, al.length() / f), reach: 0.0 });
    }
    let sources = afgeleid::sources(&terrains, &drawn_from);
    let mut out = Sheets::on_ground(&set, &ground);
    let was = if replaced.is_unknown() { &along } else { &replaced };
    let ground_change = was.other_ground(&ctx, &ground).unwrap_or_default();
    drop(ground);
    drop(doc);
    let heights: Vec<Option<(f64, f64)>> = spans.iter().map(|sp| height_range(&samples, design.as_deref(), sp.s0, sp.s1, f)).collect();
    let avail = lay.profile.h() - bands_mm - 6.0;
    let mut vert = fit_vertical(&heights, avail, req.scale, req.exaggeration);
    let span = vert.ranges.iter().map(|(b, t)| t - b).fold(0.0, f64::max);
    for r in vert.ranges.iter_mut() {
        r.1 = r.0 + span;
    }
    let lay = lay.with_profile_height(bands_mm + span * vert.v * 1000.0 / req.scale + 4.0);

    let source = tekenblad::legend_source();
    bridge::with_writes_held(|| bridge::change_table(TableOperation::LayoutSetCurrent { name: "Model".into() }))?;

    let frame = Frame { h: lay.plan.h() * k, ..frame };
    let grens = ctx.layer("AL", "TEKENBLADGRENS", Element::G)?;
    let grens_t = ctx.layer("AL", "TEKENBLADGRENS", Element::T)?;
    let match_g = ctx.layer("AL", "BLADVERWIJZING_AS", Element::G)?;
    let match_t = ctx.layer("AL", "BLADVERWIJZING_AS", Element::T)?;
    for (i, sp) in spans.iter().enumerate() {
        let d = record(&[("bladen", set.clone()), ("as", al.name.clone()), ("blad", format!("{} van {n}", i + 1)), ("van", st(&al, sp.s0, f)), ("tot", st(&al, sp.s1, f))]);
        let (hw, hh) = (frame.w / 2.0, frame.h / 2.0);
        out.put(&grens, crate::emit::polylines(&[(plan_window(sp, &frame).to_vec(), true)], &grens.name, k, Some(&d)));
        let at = add(sp.centre, rotate([-hw + 4.0 * k, hh - 5.0 * k], sp.angle));
        let t = ctx.text(at, &crate::lang::tr_format!("BLAD {} VAN {n}", "SHEET {} OF {n}", i + 1), 3.5, sp.angle, &grens_t, None);
        out.put(&grens_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    let mut matches = Vec::new();
    for sp in spans.iter().take(n.saturating_sub(1)) {
        let (p, dir) = al.at(sp.s1);
        let nrm = [-dir.sin(), dir.cos()];
        let half = frame.h * (0.5 - SIDE / 2.0);
        let label = st(&al, sp.s1, f);
        let d = record(&[("aansluitlijn", label.clone()), ("as", al.name.clone()), ("bladen", set.clone())]);
        out.put(&match_g, crate::emit::polylines(&[(vec![add(p, scaled(nrm, -half)), add(p, scaled(nrm, half))], false)], &match_g.name, k, Some(&d)));
        let at = add(add(p, scaled(nrm, half - 30.0 * k)), scaled([dir.cos(), dir.sin()], -2.0 * k));
        let t = ctx.text(at, &format!("{} {label}", tr("AANSLUITLIJN", "MATCH LINE")), 2.5, dir + FRAC_PI_2, &match_t, None);
        out.put(&match_t, [t]);
        matches.push(sp.s1 / f);
    }
    let hw = HEADER_MM * k;
    let sizes: Vec<[f64; 2]> =
        spans.iter().zip(&vert.ranges).map(|(sp, (base, top))| [hw + (sp.s1 - sp.s0) + 4.0 * k, bands_mm * k + (top - base) * vert.v * f + TITLE_MM * k]).collect();
    let gap = 15.0 * k;
    let total = [sizes.iter().map(|s| s[0]).fold(0.0, f64::max), sizes.iter().map(|s| s[1] + gap).sum::<f64>()];
    let windows: Vec<tekenblad::Window> = spans.iter().map(|sp| plan_window(sp, &frame)).collect();
    let wb = windows.iter().flatten().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let ca = as_profiel::clear_area(&ctx, &al);
    let area = [ca[0].min(wb[0]), ca[1].min(wb[1]), ca[2].max(wb[2]), ca[3].max(wb[3])];
    bridge::open_step(tr("Bladen", "Sheets"))?;
    let again = profiles_extent(&set)?.and_then(|earlier| place_again(earlier, total, TITLE_MM * k + gap, wb, k));
    let spot = again.unwrap_or_else(|| {
        let mut spot = bridge::layout_spot("onder", total, area, 30.0 * k);
        let lowest = wb[1] - 30.0 * k;
        if spot[1] + total[1] > lowest {
            let shift = spot[1] + total[1] - lowest;
            spot[1] -= shift;
            bridge::layout_spot("onder", [total[0], shift], area, 0.0);
        }
        spot
    });
    let mut y = spot[1] + total[1];
    let mut views = Vec::new();
    for (i, (sp, (base, top))) in spans.iter().zip(&vert.ranges).enumerate() {
        y -= sizes[i][1] + gap;
        let view = View { s0: sp.s0, s1: sp.s1, base: *base, top: *top, org: [spot[0], y], size: [sizes[i][0], sizes[i][1] - TITLE_MM * k] };
        let (a, b) = (st(&al, sp.s0, f), st(&al, sp.s1, f));
        let title = crate::lang::tr_format!("Lengteprofiel {name} — blad {} van {n} ({a} – {b})", "Long profile {name} — sheet {} of {n} ({a} – {b})", i + 1);
        draw_profile(&ctx, &al, &samples, design.as_deref(), &view, &rows, &vert, &title, &mut out)?;
        views.push(view);
    }
    progress(format!("{name}: {n} layouts …"));
    let crs = ctx.site.as_ref().map(|s| s.crs.clone()).unwrap_or_else(|| "—".into());
    let place = ctx.site.as_ref().map(|s| s.label.clone()).unwrap_or_default();
    let legend = tekenblad::legend_as_drawn(&windows, source.as_ref(), k);
    let credits = bridge::sources_in_sight(&|layer| source.as_ref().and_then(|source| source.layers.get(layer)).is_some_and(|layer| !layer.is_visible())).join(" · ");
    drop(source);
    let mut overflow: Option<(usize, usize)> = None;
    let (handles, layouts) = replace_set(out, axis, &name, req.paper.name, views.len(), register, |i, lname, fresh| {
        let view = &views[i];
        if fresh {
            bridge::change_table(TableOperation::LayoutSetPage { name: lname.into(), paper_size: Some([req.paper.w, req.paper.h]), rotation: Some(0), scale: Some([1.0, 1.0]) })
                .map_err(|e| format!("layout {lname}: {e}"))?;
            tekenblad::plots_transparency(lname);
        }
        let info = SheetInfo {
            project: req.project.clone().unwrap_or_default(),
            subject: req.subject.clone().unwrap_or_else(|| crate::lang::tr_format!("{name} — situatie en lengteprofiel", "{name} — plan and profile")),
            number: req.number.as_ref().map_or_else(String::new, |number| format!("{number}-{:02}", i + 1)),
            status: Some(ctx.opt.nlcs.status),
            ..SheetInfo::default()
        };
        let mut paper = Sheets::new(&set);
        let (shown, total) = sheet(&ctx, &req, &lay, &al, &spans, i, view, &vert, &info, &crs, &place, &legend, &credits, &mut paper)?;
        if shown < total {
            overflow = Some((overflow.map_or(shown, |(s, _)| s.min(shown)), total));
        }
        write_sheet(paper, &crate::lang::tr_format!("Blad {} {name}", "Sheet {} {name}", i + 1), lname)
    })?;
    afgeleid::register(afgeleid::SHEETS, &format!("{} {set}", tr("Bladen", "Sheets")), handles.first(), &[], sources).map_err(|e| format!("{} {e}", tr("Bladen gemaakt, bronregistratie mislukt.", "Sheets created, source registration failed.")))?;
    for spec in [&grens, &grens_t] {
        let _ = bridge::request(PluginRequest::ModifyLayer(ocs_plugin_api::host::LayerConfig { name: spec.name.clone(), plottable: Some(false), ..Default::default() }));
    }

    api::note("bladen", n);
    api::note("set", set.clone());
    api::note("layouts", layouts.clone());
    api::note("formaat", req.paper.name);
    api::note("schaal", req.scale);
    api::note("vschaal", vert.v);
    api::note("vschaal_gevraagd", req.exaggeration);
    api::note("profiel_past", vert.fits);
    let stations = al.stationing(f);
    api::note("aansluitlijnen", matches.iter().map(|s| stations.raw(*s)).collect::<Vec<_>>());
    if stations.has_equations() {
        api::note("aansluitlijnen_tekst", matches.iter().map(|s| stations.shown(*s)).collect::<Vec<_>>());
    }
    api::note("modelruimte", handles.len());
    api::note(
        "bladindeling",
        spans
            .iter()
            .enumerate()
            .map(|(i, sp)| {
                let sheet = serde_json::json!({
                    "blad": i + 1,
                    "van": al.start + sp.s0 / f,
                    "tot": al.start + sp.s1 / f,
                    "hoek_graden": sp.angle.to_degrees(),
                    "midden": [sp.centre[0], sp.centre[1]],
                    "layout": layouts.get(i),
                });
                stations.beside(sheet, &[("van", sp.s0 / f), ("tot", sp.s1 / f)])
            })
            .collect::<Vec<_>>(),
    );
    let (paper_name, vs) = (req.paper.name, (req.scale / vert.v).round());
    let at = if matches.is_empty() { "—".to_string() } else { matches.iter().map(|s| stations.shown(*s)).collect::<Vec<_>>().join(", ") };
    let list = layouts.join(", ");
    let mut msg = crate::lang::tr_format!("{name}: {n} blad(en) {paper_name} 1:{} (lengteprofiel verticaal 1:{vs}), aansluitlijnen op {at} — layouts {list}.", "{name}: {n} sheet(s) {paper_name} 1:{} (long profile vertical 1:{vs}), match lines at {at} — layouts {list}.", req.scale);
    bridge::sheets_were_made_again();
    msg.push_str(&ground_change);
    if vert.v < req.exaggeration - 1e-9 {
        let (a, b) = (super::exaggeration_said(req.exaggeration).with_decimal_mark(), super::exaggeration_said(vert.v).with_decimal_mark());
        msg.push_str(&crate::lang::tr_format!(" Overhoging {a}× verlaagd naar {b}× zodat het profiel op het blad past.", " Vertical exaggeration {a}× lowered to {b}× so the profile fits the sheet."));
    }
    if !vert.fits {
        msg.push_str(tr(" Let op: het profiel is hoger dan het kader en wordt afgesneden.", " Note: the profile is taller than its frame and is cut off."));
    }
    if let Some((shown, total)) = overflow {
        msg.push_str(&crate::lang::tr_format!(" De legenda toont {shown} van {total} regels: de rest past niet in de kolom.", " The legend shows {shown} of {total} rows: the rest does not fit in the column."));
    }
    if let Some(note) = legend.note {
        msg.push(' ');
        msg.push_str(&note);
    }
    Ok(msg)
}

#[allow(clippy::too_many_arguments)]
fn draw_profile(ctx: &Ctx, al: &Alignment, samples: &Samples, design: Option<&[Pvi]>, view: &View, rows: &[Row], vert: &Vertical, title: &str, out: &mut Sheets) -> Result<(), String> {
    let (f, k) = (ctx.f, ctx.k);
    let v = vert.v;
    let frame = ctx.layer("AL", "PROFIELBALK", Element::G)?;
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let ground_l = ctx.layer("GW", "MAAIVELD", Element::G)?;
    let design_l = ctx.layer("GW", "HOOGTE_AFWERKHOOGTE", Element::G)?;
    let design_t = ctx.layer("GW", "HOOGTE_AFWERKHOOGTE", Element::T)?;
    let help = ctx.layer("ZZ", "CONSTRUCTIELIJN", Element::G)?;
    let tp = ctx.layer("AM", "TANGENTPUNT", Element::G)?;
    let pl = |pts: Vec<XY>, spec: &LayerSpec| crate::emit::polylines(&[(pts, false)], &spec.name, k, None);
    let hw = HEADER_MM * k;
    let bh: f64 = rows.iter().map(|r| r.mm()).sum::<f64>() * k;
    let gx = |s: f64| view.org[0] + hw + (s - view.s0);
    let gy = |z: f64| view.org[1] + bh + (z - view.base) * v * f;
    let (x0, x1, y0, y1) = (view.org[0], gx(view.s1), view.org[1], gy(view.top));
    let row_y = |row: Row| -> (f64, f64) {
        let mut y = y0;
        for r in rows {
            if *r == row {
                return (y, y + r.mm() * k);
            }
            y += r.mm() * k;
        }
        (y0, y0)
    };
    let data = record(&[("bladprofiel", title.to_string()), ("as", al.name.clone()), ("van", st(al, view.s0, f)), ("tot", st(al, view.s1, f)), ("overhoging", format!("{v}"))]);
    out.put(&frame, crate::emit::polylines(&[(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], true)], &frame.name, k, Some(&data)));
    out.put(&frame, pl(vec![[gx(view.s0), y0], [gx(view.s0), y1]], &frame));
    let mut yy = y0;
    for r in rows {
        let (a, b) = (yy, yy + r.mm() * k);
        out.put(&frame, pl(vec![[x0, b], [x1, b]], &frame));
        let t = ctx.text([x0 + 2.0 * k, (a + b) / 2.0], r.title(), 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
        yy = b;
    }
    let mut z = view.base;
    while z <= view.top + 1e-9 {
        let y = gy(z);
        if z > view.base + 1e-9 && z < view.top - 1e-9 {
            out.put(&frame, pl(vec![[gx(view.s0), y], [x1, y]], &frame));
        }
        let t = ctx.text([gx(view.s0) - 1.5 * k, y], &nap(z, 2), 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        z += vert.step;
    }
    let label = nice_step(20.0 * ctx.opt.nlcs.scale / 1000.0) * f;
    let mut cols: Vec<f64> = al.stations(label, true).into_iter().filter(|s| *s >= view.s0 - 1e-9 && *s <= view.s1 + 1e-9).collect();
    if let Some(p) = design {
        cols.extend(p.iter().map(|q| q.s * f).filter(|s| *s > view.s0 && *s < view.s1));
    }
    cols.extend([view.s0, view.s1]);
    cols.sort_by(f64::total_cmp);
    let mut kept: Vec<f64> = Vec::new();
    for s in cols {
        if kept.last().is_none_or(|l| s - l >= 4.5 * k) {
            kept.push(s);
        } else if (s - view.s1).abs() < 1e-9 {
            kept.pop();
            kept.push(s);
        }
    }
    let (st_a, st_b) = row_y(Row::Stationering);
    let (mv_a, mv_b) = row_y(Row::Maaiveld);
    let (on_a, on_b) = row_y(Row::Ontwerp);
    let in_design = |s: f64| design.and_then(|p| (s >= p[0].s * f - 1e-9 && s <= p[p.len() - 1].s * f + 1e-9).then(|| design_z(p, s / f)));
    for s in &kept {
        let x = gx(*s);
        let low = if design.is_some() { on_a } else { mv_a };
        out.put(&frame, pl(vec![[x, low], [x, st_b]], &frame));
        if *s > view.s0 + 1e-6 && *s < view.s1 - 1e-6 {
            out.put(&frame, pl(vec![[x, gy(view.base)], [x, y1]], &frame));
        }
        let rot = FRAC_PI_2;
        out.put(&frame_t, [ctx.text([x - 1.0 * k, (st_a + st_b) / 2.0], &st(al, *s, f), 1.8, rot, &frame_t, None)]);
        if let Some(z) = samples.at(*s) {
            out.put(&frame_t, [ctx.text([x - 1.0 * k, (mv_a + mv_b) / 2.0], &nap(z, 2), 1.8, rot, &frame_t, None)]);
        }
        if design.is_some() {
            if let Some(z) = in_design(*s) {
                out.put(&frame_t, [ctx.text([x - 1.0 * k, (on_a + on_b) / 2.0], &nap(z, 2), 1.8, rot, &frame_t, None)]);
            }
        }
    }
    let (al_a, al_b) = row_y(Row::Alignement);
    let mid = (al_a + al_b) / 2.0;
    let mut run: f64 = 0.0;
    for seg in &al.segs {
        let l = seg.length();
        let (a, b) = (run.max(view.s0), (run + l).min(view.s1));
        if b > a {
            match seg {
                Seg::Line { .. } => out.put(&frame, pl(vec![[gx(a), mid], [gx(b), mid]], &frame)),
                Seg::Spiral { k0, k1, .. } => {
                    let level = |k: f64| if k.abs() < 1e-12 { mid } else { mid + k.signum() * 0.28 * (al_b - al_a) };
                    let (y0, y1) = (level(*k0), level(*k1));
                    let at = |s: f64| y0 + (y1 - y0) * ((s - run) / l).clamp(0.0, 1.0);
                    out.put(&frame, pl(vec![[gx(a), at(a)], [gx(b), at(b)]], &frame));
                    if let Some(aa) = seg.spiral_a().filter(|_| b - a > 16.0 * k) {
                        let ty = (at(a) + at(b)) / 2.0 - (y1 - y0).signum() * 0.22 * (al_b - al_a);
                        out.put(&frame_t, [ctx.text([gx((a + b) / 2.0), ty], &format!("A {:.0}", aa / f), 1.8, 0.0, &frame_t, None)]);
                    }
                }
                Seg::Arc { r, sweep, .. } => {
                    let y = mid + sweep.signum() * 0.28 * (al_b - al_a);
                    out.put(&frame, pl(vec![[gx(a), mid], [gx(a), y], [gx(b), y], [gx(b), mid]], &frame));
                    if b - a > 16.0 * k {
                        let ty = y - sweep.signum() * 0.22 * (al_b - al_a);
                        out.put(&frame_t, [ctx.text([gx((a + b) / 2.0), ty], &format!("R {:.0}", r / f), 1.8, 0.0, &frame_t, None)]);
                    }
                }
            }
        }
        run += l;
    }
    for m in al.marks() {
        if m.s > view.s0 + 1e-6 && m.s < view.s1 - 1e-6 {
            out.put(&tp, pl(vec![[gx(m.s), al_b], [gx(m.s), y1]], &tp));
        }
    }
    let mut pts: Vec<(f64, Option<f64>)> = vec![(view.s0, samples.at(view.s0))];
    pts.extend(samples.s.iter().zip(&samples.z).filter(|(s, _)| **s > view.s0 && **s < view.s1).map(|(s, z)| (*s, *z)));
    pts.push((view.s1, samples.at(view.s1)));
    let mut line: Vec<XY> = Vec::new();
    for (s, z) in pts {
        match z {
            Some(z) => line.push([gx(s), gy(z)]),
            None => {
                if line.len() > 1 {
                    out.put(&ground_l, pl(std::mem::take(&mut line), &ground_l));
                }
                line.clear();
            }
        }
    }
    if line.len() > 1 {
        out.put(&ground_l, pl(line, &ground_l));
    }
    if let Some(p) = design {
        let (d0, d1) = ((p[0].s * f).max(view.s0), (p[p.len() - 1].s * f).min(view.s1));
        if d1 > d0 {
            let step = (ctx.opt.step.max(0.25) * f).min((d1 - d0) / 4.0);
            let mut ss: Vec<f64> = Vec::new();
            let mut s = d0;
            while s < d1 {
                ss.push(s);
                s += step;
            }
            ss.push(d1);
            for q in p {
                ss.extend([(q.s - q.l / 2.0) * f, (q.s + q.l / 2.0) * f]);
            }
            ss.retain(|s| *s >= d0 - 1e-9 && *s <= d1 + 1e-9);
            ss.sort_by(f64::total_cmp);
            ss.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
            out.put(&design_l, pl(ss.iter().map(|s| [gx(*s), gy(design_z(p, s / f))]).collect(), &design_l));
        }
        let (hl_a, hl_b) = row_y(Row::Helling);
        for (j, q) in p.iter().enumerate() {
            let qs = q.s * f;
            if q.l > 0.0 && j > 0 && j + 1 < p.len() {
                let (g1, g2) = (grade(&p[j - 1], q), grade(q, &p[j + 1]));
                let (c0, c1) = ((q.s - q.l / 2.0) * f, (q.s + q.l / 2.0) * f);
                if qs >= view.s0 && qs <= view.s1 {
                    let tip = [gx(qs), gy(q.z)];
                    let (za, zb) = (q.z - g1 * q.l / 2.0, q.z + g2 * q.l / 2.0);
                    if c0 >= view.s0 && c1 <= view.s1 {
                        out.put(&help, pl(vec![[gx(c0), gy(za)], tip, [gx(c1), gy(zb)]], &help));
                    }
                    out.put(&design_l, crate::emit::markers(&[tip], &design_l.name, 0.8 * k, None));
                    let t = ctx.text([tip[0], tip[1] + 2.8 * k], &format!("PVI {}", nap(q.z, 2)), 1.8, 0.0, &design_t, None);
                    out.put(&design_t, [t]);
                }
                let (a, b) = (c0.max(view.s0), c1.min(view.s1));
                if b > a {
                    out.put(&frame, crate::emit::polylines(&[(vec![[gx(a), hl_a + 1.5 * k], [gx(b), hl_a + 1.5 * k], [gx(b), hl_b - 1.5 * k], [gx(a), hl_b - 1.5 * k]], true)], &frame.name, k, None));
                    let dg = (g2 - g1).abs();
                    let kind = if g2 < g1 { tr("top", "crest") } else { tr("voet", "sag") };
                    let w = (b - a) / k;
                    let text = if dg < 1e-9 {
                        String::new()
                    } else if w > 34.0 {
                        format!("{kind} R {:.0} L {:.0}", q.l / dg, q.l)
                    } else if w > 16.0 {
                        format!("R {:.0}", q.l / dg)
                    } else {
                        String::new()
                    };
                    if !text.is_empty() {
                        out.put(&frame_t, [ctx.text([gx((a + b) / 2.0), (hl_a + hl_b) / 2.0], &text, 1.8, 0.0, &frame_t, None)]);
                    }
                }
            }
        }
        for w in p.windows(2) {
            let g = grade(&w[0], &w[1]);
            let (a, b) = (((w[0].s + w[0].l / 2.0) * f).max(view.s0), ((w[1].s - w[1].l / 2.0) * f).min(view.s1));
            if b - a > 14.0 * k {
                let text = format!("{:+.2} %", g * 100.0).with_decimal_mark();
                out.put(&frame_t, [ctx.text([gx((a + b) / 2.0), (hl_a + hl_b) / 2.0], &text, 1.8, 0.0, &frame_t, None)]);
                let cx = gx((a + b) / 2.0) + 11.0 * k;
                let dy = if g > 0.0 { 1.5 * k } else if g < 0.0 { -1.5 * k } else { 0.0 };
                let yc = (hl_a + hl_b) / 2.0;
                out.put(&frame, pl(vec![[cx - 3.0 * k, yc - dy], [cx + 3.0 * k, yc + dy]], &frame));
            }
        }
    }
    let t = ctx.text([x0, y1 + 9.0 * k], title, 2.5, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let (hs, vs) = (ctx.opt.nlcs.scale, (ctx.opt.nlcs.scale / v).round());
    let sub = crate::lang::tr_format!("horizontaal 1:{hs} · verticaal 1:{vs} (overhoging {}×)", "horizontal 1:{hs} · vertical 1:{vs} (exaggeration {}×)", super::exaggeration_said(v));
    let t = ctx.text([x0, y1 + 4.0 * k], &sub.with_decimal_mark(), 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    Ok(())
}

fn grade(a: &Pvi, b: &Pvi) -> f64 {
    (b.z - a.z) / (b.s - a.s).max(1e-9)
}

fn viewport(r: &Rect, target: XY, view_height: f64, twist: f64, layer: &str, data: &ExtendedDataRecord) -> EntityType {
    crate::emit::viewport(r.centre(), [r.w(), r.h()], target, view_height, twist, layer, data)
}

fn ptext(at: XY, value: &str, mm: f64, rot: f64, spec: &LayerSpec, h: TextHorizontalAlignment) -> EntityType {
    let mut t = crate::emit::text(at, value, mm, rot, &spec.name, None);
    tekenblad::text_weight(&mut t, mm);
    aligned(t, h, TextVerticalAlignment::Middle)
}

fn legend_x(col: &Rect) -> (f64, f64) {
    (col.x0 + 5.0, col.x1 - 5.0)
}

#[allow(clippy::too_many_arguments)]
fn sheet(ctx: &Ctx, req: &Request, lay: &SheetLayout, al: &Alignment, spans: &[Span], i: usize, view: &View, vert: &Vertical, info: &SheetInfo, crs: &str, place: &str, legend: &tekenblad::Legend, sources: &str, out: &mut Sheets) -> Result<(usize, usize), String> {
    let (f, k) = (ctx.f, ctx.k);
    let n = spans.len();
    let sp = &spans[i];
    let p = &req.paper;
    let mut parts = tekenblad::Parts::new([0.0, 0.0], 1.0, &ctx.opt.nlcs);
    parts.frame(p.w, p.h);
    let col = lay.column;
    parts.line("TEKENBLAD_DEELKADER", &[(col.x0, col.y0), (col.x0, col.y1)]);
    let info = SheetInfo { sources: sources.to_owned(), ..info.clone() };
    parts.title_block(col.x0, col.x1, &info, &ctx.opt.nlcs, &format!("{} {}", p.name, crate::lang::tr("liggend", "landscape")), crs, place);
    let tb = col.y0 + tekenblad::Parts::TITLE_H;
    parts.line("TEKENBLAD_DEELKADER", &[(col.x0, tb), (col.x1, tb)]);
    let cxm = (col.x0 + col.x1) / 2.0;
    parts.text("TEKENBLAD_TITELBLOK", cxm, tb + 15.0, &crate::lang::tr_format!("BLAD {} VAN {n}", "SHEET {} OF {n}", i + 1), 5.0, false);
    parts.text("TEKENBLAD_TITELBLOK", cxm, tb + 6.5, &format!("{} — {}", st(al, sp.s0, f), st(al, sp.s1, f)), 2.5, false);
    parts.line("TEKENBLAD_DEELKADER", &[(col.x0, tb + 24.0), (col.x1, tb + 24.0)]);
    let ysc = tb + 34.0;
    parts.scale_bar(col.x0 + 8.0, ysc, req.scale);
    let vscale = (req.scale / vert.v).round();
    let hs = req.scale;
    parts.text("TEKENBLAD_SCHAALBALK", col.x0 + 8.0, ysc + 12.0, &crate::lang::tr_format!("lengteprofiel: horizontaal 1:{hs} · verticaal 1:{vscale}", "profile: horizontal 1:{hs} · vertical 1:{vscale}"), 1.8, true);
    parts.line("TEKENBLAD_DEELKADER", &[(col.x0, ysc + 18.0), (col.x1, ysc + 18.0)]);
    let ylg = ysc + 58.0;
    parts.line("TEKENBLAD_DEELKADER", &[(col.x0, ylg), (col.x1, ylg)]);
    let (lx0, lx1) = legend_x(&col);
    let counts = parts.legend_as_drawn(legend, lx0, lx1, ylg + 4.0, col.y1 - 4.0);
    for (spec, e) in parts.finish() {
        out.put(&spec, e);
    }
    let twist = -sp.angle;
    let orient = ctx.layer("AL", "ORIENTATIE", Element::S)?;
    let c = [cxm, ysc + 38.0];
    let shape = |pts: &[XY]| -> Vec<XY> { pts.iter().map(|q| add(c, rotate(*q, twist))).collect() };
    out.put(&orient, crate::emit::polylines(&[(shape(&[[0.0, 11.0], [4.0, -6.0], [0.0, -3.0], [-4.0, -6.0]]), true)], &orient.name, 1.0, None));
    out.put(&orient, crate::emit::polylines(&[(shape(&[[0.0, 11.0], [0.0, -3.0], [4.0, -6.0]]), true)], &orient.name, 1.0, None));
    let tip = add(c, rotate([0.0, 15.0], twist));
    out.put(&orient, [ptext(tip, "N", 3.5, 0.0, &orient, TextHorizontalAlignment::Center)]);
    let explain = ctx.layer("AL", "TEKENBLAD_VERKLARING", Element::T)?;
    let (pl, pr) = (lay.plan, lay.profile);
    let pr = Rect { x0: pr.x0, y0: pr.y0, x1: (pr.x0 + view.size[0] / k + 4.0).min(pr.x1), y1: (pr.y0 + view.size[1] / k + 4.0).min(pr.y1) };
    let (a, b) = (st(al, sp.s0, f), st(al, sp.s1, f));
    let mut title = |x: f64, y: f64, big: &str, small: String| {
        out.put(&explain, [ptext([x, y], big, 3.5, 0.0, &explain, TextHorizontalAlignment::Left)]);
        let after = x + big.chars().count() as f64 * 3.5 * 0.95 + 5.0;
        out.put(&explain, [ptext([after, y], &small, 2.5, 0.0, &explain, TextHorizontalAlignment::Left)]);
    };
    title(pl.x0, pl.y1 + 4.5, tr("SITUATIE", "PLAN"), crate::lang::tr_format!("schaal 1:{hs}", "scale 1:{hs}"));
    title(pr.x0, pr.y1 + 4.5, tr("LENGTEPROFIEL", "PROFILE"), crate::lang::tr_format!("horizontaal 1:{hs} · verticaal 1:{vscale} · {a} — {b}", "horizontal 1:{hs} · vertical 1:{vscale} · {a} — {b}"));
    let part = ctx.layer("AL", "TEKENBLAD_DEELKADER", Element::G)?;
    for r in [&pl, &pr] {
        out.put(&part, crate::emit::polylines(&[(vec![[r.x0, r.y0], [r.x1, r.y0], [r.x1, r.y1], [r.x0, r.y1]], true)], &part.name, 1.0, None));
    }
    let vpl = ctx.layer("AL", "TEKENBLAD_VIEWPORT", Element::G)?;
    let d = record(&[("blad", format!("{} van {n}", i + 1)), ("aanzicht", "situatie".into())]);
    out.put(&vpl, [viewport(&pl, sp.centre, pl.h() * k, twist, &vpl.name, &d)]);
    let w_model = [pr.w() * k, pr.h() * k];
    let target = [view.org[0] - 2.0 * k + w_model[0] / 2.0, view.org[1] - 2.0 * k + w_model[1] / 2.0];
    let d = record(&[("blad", format!("{} van {n}", i + 1)), ("aanzicht", "lengteprofiel".into())]);
    out.put(&vpl, [viewport(&pr, target, pr.h() * k, 0.0, &vpl.name, &d)]);
    let refs = ctx.layer("AL", "BLADVERWIJZING_AS", Element::T)?;
    let to_paper = |q: XY| -> XY { add(pl.centre(), scaled(rotate([q[0] - sp.centre[0], q[1] - sp.centre[1]], twist), 1.0 / k)) };
    let mut refer = |s: f64, other: usize, after: bool| {
        let (q, dir) = al.at(s);
        let nrm = [-dir.sin(), dir.cos()];
        let at = to_paper(add(q, scaled(nrm, 9.0 * k)));
        let (x, yt) = (at[0], at[1].clamp(pl.y0 + 4.0, pl.y1 - 4.0));
        if x < pl.x0 + 2.0 || x > pl.x1 - 2.0 {
            return;
        }
        let (xt, h) = if after { (x + 2.5, TextHorizontalAlignment::Left) } else { (x - 2.5, TextHorizontalAlignment::Right) };
        let text = crate::lang::tr_format!("ZIE BLAD {other}", "SEE SHEET {other}");
        out.put(&refs, [ptext([xt, yt], &text, 2.5, 0.0, &refs, h)]);
    };
    if i > 0 {
        refer(sp.s0, i, false);
    }
    if i + 1 < n {
        refer(sp.s1, i + 2, true);
    }
    Ok(counts)
}

fn is_whole_pdf(path: &std::path::Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut tail = Vec::new();
    std::fs::File::open(path)
        .and_then(|mut file| {
            let size = file.metadata()?.len();
            file.seek(SeekFrom::Start(size.saturating_sub(32)))?;
            file.read_to_end(&mut tail)
        })
        .is_ok_and(|_| tail.windows(5).any(|w| w == b"%%EOF"))
}

pub fn pdf(name: Option<String>, axis: Option<Handle>, dir: Option<std::path::PathBuf>, progress: &dyn Fn(String)) -> Result<String, String> {
    let mut sheets: Vec<_> = sheets_read()?.unwrap_or_default().into_iter().map(Listed::with_axis).collect();
    let mut wanted = name;
    if let (None, Some(h)) = (&wanted, axis) {
        let (al, h, _) = as_profiel::axis(&super::document_without_selection(&[], &[h])?, Some(h))?;
        let base = or_unnamed(&al.name);
        let own = sheets.iter().zip(lines_drawn_for(&sheets)).filter(|(_, line)| *line == Some(h)).map(|(l, _)| l.clone()).collect::<Vec<_>>();
        sheets = if own.is_empty() { sheets.into_iter().filter(|l| l.axis.is_none() && l.name == base).collect() } else { own };
        wanted = Some(base.to_string());
    } else if let Some(name) = &wanted {
        sheets.retain(|l| l.name == *name);
    }
    let mut seen = std::collections::HashSet::new();
    sheets.retain(|l| seen.insert(l.layout.to_lowercase()));
    if sheets.is_empty() {
        return Err(match wanted {
            Some(a) => crate::lang::tr_format!("geen bladen van {a}: maak ze eerst met CIV_SHEETS", "no sheets of {a}: make them with CIV_SHEETS first"),
            None => tr("geen bladen in deze tekening: maak ze eerst met CIV_SHEETS", "no sheets in this drawing: make them first with CIV_SHEETS").into(),
        });
    }
    let spaced = |p: &std::path::Path| p.to_string_lossy().chars().any(char::is_whitespace);
    let mut dir = dir.unwrap_or_else(|| bridge::beside_drawing("bladen"));
    if spaced(&dir) {
        dir = crate::gis::servers::config_dir().join("bladen");
    }
    if spaced(&dir) {
        let d = dir.display();
        return Err(crate::lang::tr_format!("de map {d} bevat een spatie; geef MAP=<map zonder spaties>", "the folder {d} contains a space; give MAP=<folder without spaces>"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut done = Vec::new();
    for (i, Listed { layout, paper, .. }) in sheets.iter().enumerate() {
        progress(format!("PDF {}/{}: {layout} …", i + 1, sheets.len()));
        let path = dir.join(format!("{layout}.pdf"));
        let p = path.display();
        if let Err(error) = std::fs::remove_file(&path) {
            if path.exists() {
                return Err(crate::lang::tr_format!(
                    "{layout}: de vorige PDF kan niet worden vervangen ({p}: {error}). Staat hij open in een ander programma, of mag er in deze map niet worden geschreven?",
                    "{layout}: the earlier PDF cannot be replaced ({p}: {error}). Is it open in another program, or is writing in this folder not allowed?"
                ));
            }
        }
        let line = format!("-PLOT Y {layout} PDF {paper} Millimeters Landscape N Layout 1:1 Center N Y N N N {p} N Y");
        bridge::execute(&line)?;
        if !is_whole_pdf(&path) {
            return Err(crate::lang::tr_format!(
                "{layout}: Open CAD Studio schreef geen PDF ({p}). Mag er in deze map worden geschreven? De reden staat op de opdrachtregel.",
                "{layout}: Open CAD Studio wrote no PDF ({p}). Is writing in this folder allowed? The command line gives the reason."
            ));
        }
        done.push(path.display().to_string());
    }
    api::note("pdf", done.clone());
    api::note("map", dir.display().to_string());
    let (n, d) = (done.len(), dir.display());
    Ok(crate::lang::tr_format!("{n} blad(en) als PDF in {d}.", "{n} sheet(s) as PDF in {d}."))
}

#[cfg(test)]
mod tests {
    use ocs_plugin_api::host::codec::tables::Layer;
    use std::f64::consts::PI;

    use super::*;

    #[test]
    fn replacing_a_set_with_a_locked_frame_layer_leaves_one_set_and_the_lock() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::{tables::Layer, CadDocument, Point};

        crate::settings::with_test_file(|| {
            let spec = |element| crate::nlcs::layer(crate::nlcs::object_by_name("AL", "TEKENBLADGRENS").unwrap(), crate::nlcs::Status::B, "XX", element);
            let (frame, text) = (spec(Element::G), spec(Element::T));
            let on = |layer: &str| {
                let mut point = Point::default();
                point.common.layer = layer.into();
                EntityType::Point(point)
            };
            let mut doc = CadDocument::new();
            let mut locked = Layer::new(&frame.name);
            locked.flags.locked = true;
            doc.layers.add(locked).unwrap();
            doc.layers.add(Layer::new(&text.name)).unwrap();
            let old = [doc.add_entity(on(&frame.name)).unwrap(), doc.add_entity(on(&text.name)).unwrap()];
            let axis = doc.add_entity(on("0")).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(doc, false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 142_102, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let (new, index) = bridge::with_command_context(target, None, None, || {
                bridge::index_add("bladen", "As 1 A3", &old, true);
                drawing.log.lock().unwrap().clear();
                let mut model = Sheets::new("As 1 A3");
                model.put(&frame, [on(&frame.name)]);
                model.put(&text, [on(&text.name)]);
                (replace_model(model, "As 1 A3", "Bladen As 1", axis).unwrap(), indexed("As 1 A3"))
            });
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", "end"]);
            assert_eq!(index, new);
            let doc = drawing.doc.lock().unwrap();
            let left: Vec<_> = doc.model_space_entities().map(|e| e.common().handle).filter(|h| *h != axis).collect();
            assert_eq!(left.len(), 2, "one set: {left:?}");
            assert!(new.iter().all(|h| left.contains(h)) && old.iter().all(|h| !left.contains(h)));
            assert!(doc.layers.get(&frame.name).unwrap().is_locked());
            assert!(!doc.layers.get(&text.name).unwrap().is_locked());
        });
    }

    #[test]
    fn a_sheet_writes_onto_a_locked_legend_layer_and_locks_it_again() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::{tables::Layer, CadDocument, Point};

        crate::settings::with_test_file(|| {
            let spec = crate::nlcs::layer(crate::nlcs::object_by_name("AL", "LEGENDA").unwrap(), crate::nlcs::Status::B, "XX", Element::G);
            let mut doc = CadDocument::new();
            let mut legend = Layer::new(&spec.name);
            legend.flags.locked = true;
            doc.layers.add(legend).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(doc, false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 142_101, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let mut paper = Sheets::new("As 1 A3");
                let mut sample = Point::default();
                sample.common.layer = spec.name.clone();
                paper.put(&spec, [EntityType::Point(sample)]);
                write_sheet(paper, "Blad 1 As 1", "As 1 A3 blad 1").unwrap();
            });
            let doc = drawing.doc.lock().unwrap();
            let sheet: Vec<_> = drawing.outside.lock().unwrap().iter().filter_map(|h| doc.get_entity(*h)).map(|e| e.common().layer.clone()).collect();
            assert_eq!(sheet, [spec.name.clone()], "the sample is in the sheet's layout");
            assert!(doc.layers.get(&spec.name).unwrap().is_locked());
        });
    }

    fn frame_layer() -> LayerSpec {
        crate::nlcs::layer(crate::nlcs::object_by_name("AL", "TEKENBLADGRENS").unwrap(), crate::nlcs::Status::B, "XX", Element::G)
    }

    fn point_on(layer: &str) -> EntityType {
        let mut point = ocs_plugin_api::host::codec::Point::default();
        point.common.layer = layer.into();
        EntityType::Point(point)
    }

    fn sheet_drawing<R>(
        n: usize,
        setup: impl FnOnce(&mut crate::bridge::replacement_test_host::Drawing),
        f: impl FnOnce(&std::sync::Arc<crate::bridge::replacement_test_host::Drawing>, &[Handle], Handle) -> R,
    ) -> R {
        use ocs_plugin_api::host::codec::{tables::Layer, CadDocument};
        let frame = frame_layer();
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new(&frame.name)).unwrap();
        let old: Vec<Handle> = (0..n).map(|_| doc.add_entity(point_on(&frame.name)).unwrap()).collect();
        let axis = doc.add_entity(point_on("0")).unwrap();
        let mut drawing = crate::bridge::replacement_test_host::Drawing::new(doc, false);
        setup(&mut drawing);
        let drawing = std::sync::Arc::new(drawing);
        let target = bridge::Target { sender: drawing.clone(), tab_id: 142_103, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, None, None, || {
            bridge::index_add("bladen", "As 1 A3", &old, true);
            f(&drawing, &old, axis)
        })
    }

    fn new_set(n: usize) -> Sheets {
        let frame = frame_layer();
        let mut model = Sheets::new("As 1 A3");
        model.put(&frame, (0..n).map(|_| point_on(&frame.name)));
        model
    }

    fn model_space(drawing: &crate::bridge::replacement_test_host::Drawing) -> Vec<Handle> {
        let frame = frame_layer().name;
        drawing.doc.lock().unwrap().model_space_entities().filter(|e| e.common().layer == frame).map(|e| e.common().handle).collect()
    }

    fn nothing_outside(drawing: &crate::bridge::replacement_test_host::Drawing) -> bool {
        let doc = drawing.doc.lock().unwrap();
        drawing.outside.lock().unwrap().iter().all(|h| doc.get_entity(*h).is_none())
    }

    #[test]
    fn running_a_set_again_after_a_refused_removal_leaves_one_set() {
        crate::settings::with_test_file(|| {
            sheet_drawing(2, |_| {}, |drawing, old, axis| {
                drawing.refuse.lock().unwrap().push(old[1]);
                assert!(replace_model(new_set(2), "As 1 A3", "Bladen As 1", axis).is_err());
                let index = indexed("As 1 A3");
                assert!(model_space(drawing).iter().all(|h| index.contains(h)), "every element of the set is in the index");
                drawing.refuse.lock().unwrap().clear();
                let new = replace_model(new_set(2), "As 1 A3", "Bladen As 1", axis).unwrap();
                assert_eq!(model_space(drawing), new);
                assert_eq!(indexed("As 1 A3"), new);
            });
        });
    }

    #[test]
    fn a_refused_write_leaves_the_old_set_as_it_was() {
        crate::settings::with_test_file(|| {
            sheet_drawing(2, |d| d.reject_profile = true, |drawing, old, axis| {
                let frame = frame_layer();
                let mut model = new_set(1);
                let mut refused = point_on(&frame.name);
                refused.common_mut().extended_data.add_record(record(&[("rioolprofiel", "x".into())]));
                model.put(&frame, [refused]);
                assert!(replace_model(model, "As 1 A3", "Bladen As 1", axis).is_err());
                assert_eq!(model_space(drawing), old);
                assert_eq!(indexed("As 1 A3"), old);
            });
        });
    }

    #[test]
    fn an_original_gone_already_counts_as_removed() {
        crate::settings::with_test_file(|| {
            sheet_drawing(0, |_| {}, |_, _, axis| {
                bridge::replace_in("Bladen As 1", Vec::new(), &[(Handle::new(0x4242), frame_layer().name)], axis, "", |_| Ok(())).unwrap().originals_removed.unwrap();
            });
        });
    }

    #[test]
    fn a_set_started_from_a_sheet_layout_writes_its_model_part_in_model_space() {
        crate::settings::with_test_file(|| {
            sheet_drawing(1, |d| *d.layout.get_mut().unwrap() = "As 1 A3 blad 1".into(), |drawing, _, axis| {
                let new = replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).unwrap();
                assert_eq!(*drawing.layout.lock().unwrap(), "Model");
                assert!(drawing.outside.lock().unwrap().is_empty());
                assert_eq!(model_space(drawing), new);
            });
        });
    }

    #[test]
    fn a_set_written_into_an_open_block_is_taken_back() {
        crate::settings::with_test_file(|| {
            sheet_drawing(1, |d| d.block_edit = true, |drawing, old, axis| {
                assert!(replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).is_err());
                assert!(nothing_outside(drawing));
                assert_eq!(model_space(drawing), old);
                assert_eq!(indexed("As 1 A3"), old);
            });
        });
    }

    #[test]
    fn a_set_written_into_an_open_block_on_a_locked_frame_layer_is_taken_back() {
        let lock = |d: &mut crate::bridge::replacement_test_host::Drawing| {
            d.block_edit = true;
            d.doc.get_mut().unwrap().layers.get_mut(&frame_layer().name).unwrap().flags.locked = true;
        };
        crate::settings::with_test_file(|| {
            sheet_drawing(1, lock, |drawing, old, axis| {
                assert!(replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).is_err());
                assert!(nothing_outside(drawing));
                assert_eq!(model_space(drawing), old);
                assert_eq!(indexed("As 1 A3"), old);
                assert!(drawing.doc.lock().unwrap().layers.get(&frame_layer().name).unwrap().is_locked());
            });
        });
    }

    #[test]
    fn a_set_started_in_an_unchanged_block_editor_is_one_undo_step() {
        crate::settings::with_test_file(|| {
            sheet_drawing(1, |d| *d.clean_block_edit.get_mut().unwrap() = true, |drawing, _, axis| {
                drawing.log.lock().unwrap().clear();
                let new = replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).unwrap();
                assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", "end"]);
                assert_eq!(model_space(drawing), new);
                assert!(drawing.outside.lock().unwrap().is_empty());
            });
        });
    }

    #[test]
    fn going_back_to_model_space_after_the_sheets_leaves_no_undo_step() {
        crate::settings::with_test_file(|| {
            sheet_drawing(0, |d| *d.layout.get_mut().unwrap() = "As 1 A3 blad 1".into(), |drawing, _, _| {
                drawing.log.lock().unwrap().clear();
                drop(BackToModel);
                assert!(drawing.log.lock().unwrap().is_empty(), "{:?}", drawing.log.lock().unwrap());
                assert_eq!(*drawing.layout.lock().unwrap(), "Model");
            });
        });
    }

    #[test]
    fn a_set_started_while_another_writes_a_sheet_leaves_that_sheet_in_its_layout() {
        crate::settings::with_test_file(|| {
            sheet_drawing(1, |d| d.hold_sheet = true, |drawing, _, axis| {
                let target = bridge::target().unwrap();
                let first = std::thread::spawn(move || {
                    bridge::with_command_context(target, None, None, || {
                        let frame = frame_layer();
                        let mut paper = Sheets::new("As 2 A3");
                        paper.put(&frame, [point_on(&frame.name)]);
                        write_sheet(paper, "Blad 1 As 2", "As 2 A3 blad 1")
                    })
                });
                while *drawing.layout.lock().unwrap() != "As 2 A3 blad 1" {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let new = replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).unwrap();
                first.join().unwrap().unwrap();
                assert_eq!(drawing.outside.lock().unwrap().len(), 1, "the sheet is in its layout");
                assert_eq!(model_space(drawing), new);
            });
        });
    }

    #[test]
    fn two_sets_started_together_leave_one_set() {
        crate::settings::with_test_file(|| {
            sheet_drawing(1, |d| d.meet = Some(Default::default()), |drawing, _, axis| {
                let (target, set) = (bridge::target().unwrap(), new_set(1));
                let other = std::thread::spawn(move || {
                    bridge::with_command_context(target, None, None, || replace_model(set, "As 1 A3", "Bladen As 1", axis).unwrap())
                });
                replace_model(new_set(1), "As 1 A3", "Bladen As 1", axis).unwrap();
                other.join().unwrap();
                assert_eq!(model_space(drawing), indexed("As 1 A3"));
            });
        });
    }

    fn frame(w: f64, h: f64, overlap: f64, max_len: f64, round: f64) -> Frame {
        Frame { w, h, overlap, max_len, round, stations: Stationing::without_equations(0.0) }
    }

    fn inside(al: &Alignment, sp: &Span, fr: &Frame) -> bool {
        let (lo, hi) = ((sp.s0 - fr.overlap / 2.0).max(0.0), (sp.s1 + fr.overlap / 2.0).min(al.length()));
        (0..=200).all(|i| {
            let (p, _) = al.at(lo + (hi - lo) * i as f64 / 200.0);
            let q = rotate([p[0] - sp.centre[0], p[1] - sp.centre[1]], -sp.angle);
            q[0].abs() <= fr.w / 2.0 + 1e-6 && q[1].abs() <= fr.h / 2.0 + 1e-6
        })
    }

    #[test]
    fn the_legend_of_a_turned_set_leaves_out_what_no_plan_window_shows() {
        use crate::tekenblad::test_drawing::{drawing, in_drawing};
        use ocs_plugin_api::host::codec::CadDocument;
        let al = Alignment::from_pis(&[[0.0, 0.0], [1000.0, 1000.0]], &[]).unwrap();
        let fr = frame(600.0, 300.0, 20.0, 580.0, 10.0);
        let windows: Vec<tekenblad::Window> = divide(&al, &fr).iter().map(|sp| plan_window(sp, &fr)).collect();
        let layer = |group: &str, object: &str| crate::nlcs::layer(crate::nlcs::object_by_name(group, object).unwrap(), crate::nlcs::Status::B, "XX", Element::G).name;
        let (road, canal) = (layer("VH", "GESLOTENVERHARDING_ASFALT"), layer("GW", "WATERGANG"));
        let (on_road, corner) = ([495.0, 495.0, 505.0, 505.0], [990.0, 0.0, 1000.0, 10.0]);
        let all = windows.iter().flatten();
        assert!(all.clone().any(|p| p[0] >= corner[2]) && all.clone().any(|p| p[1] <= corner[1]), "{windows:?}");
        let mut doc = CadDocument::new();
        for name in [&road, &canal] {
            let _ = doc.layers.add(Layer::new(name));
        }
        let source = tekenblad::LegendSource::of(doc);
        for (tab, source) in [(142_201u64, Some(&source)), (142_202, None)] {
            let host = drawing(&[(&road, on_road), (&canal, corner)]);
            let (legend, _) = in_drawing(tab, host, || tekenblad::legend_layers(&windows, source));
            let names: Vec<&str> = legend.layers.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, [road.as_str()], "with the layer table: {}", source.is_some());
        }
    }

    #[test]
    fn an_a3_legend_gives_a_long_name_and_its_status_in_full() {
        let col = sheet_layout(&Paper::parse("A3").unwrap()).column;
        let (x0, x1) = legend_x(&col);
        let kerb = crate::nlcs::object_by_name("VH", "KANTOPSLUITING_TROTTOIRBAND_180X200").unwrap();
        let layers: Vec<Layer> = [crate::nlcs::Status::B, crate::nlcs::Status::N].map(|status| tekenblad::as_drawn(crate::nlcs::layer(kerb, status, "XX", Element::G), None)).into();
        let mut parts = tekenblad::Parts::new([0.0, 0.0], 1.0, &crate::basisdata::NlcsOptions::default());
        assert_eq!(parts.legend(&layers, x0, (x0 + x1) / 2.0, 0.0, 150.0), (2, 2));
        let texts: Vec<String> = parts
            .finish()
            .into_iter()
            .flat_map(|(_, e)| e)
            .filter_map(|e| match e {
                EntityType::Text(t) => Some(t.value),
                _ => None,
            })
            .collect();
        for status in [tr("bestaand", "existing"), tr("nieuw", "new")] {
            let label = format!("{} ({status})", crate::words::plain_name(&kerb.name));
            assert!(texts.join(" ").contains(&label), "{label} in {texts:?}");
        }
    }

    #[test]
    fn a_straight_axis_in_equal_sheets() {
        let al = Alignment::from_pis(&[[0.0, 0.0], [1000.0, 0.0]], &[]).unwrap();
        let fr = frame(600.0, 300.0, 20.0, 580.0, 10.0);
        let spans = divide(&al, &fr);
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].s0, spans[0].s1, spans[1].s1), (0.0, 500.0, 1000.0));
        assert!(spans.iter().all(|s| s.angle.abs() < 1e-9));
        assert!((spans[0].centre[0] - 255.0).abs() < 1e-6 && spans[0].centre[1].abs() < 1e-9);
        assert!(spans.iter().all(|s| inside(&al, s, &fr)));
        let al = Alignment::from_pis(&[[0.0, 0.0], [0.0, 120.0]], &[]).unwrap();
        let spans = divide(&al, &fr);
        assert_eq!(spans.len(), 1);
        assert!((spans[0].angle - FRAC_PI_2).abs() < 1e-9);
    }

    #[test]
    fn the_profile_width_limits_a_sheet() {
        let al = Alignment::from_pis(&[[0.0, 0.0], [1000.0, 0.0]], &[]).unwrap();
        let spans = divide(&al, &frame(600.0, 300.0, 20.0, 230.0, 10.0));
        assert_eq!(spans.len(), 5);
        assert!(spans.iter().all(|s| s.s1 - s.s0 <= 230.0 + 1e-9));
        assert!(spans.windows(2).all(|w| (w[0].s1 - w[1].s0).abs() < 1e-12));
    }

    #[test]
    fn curves_turn_and_shorten_the_sheets() {
        let al = Alignment::from_pis(&[[0.0, 0.0], [400.0, 0.0], [400.0, 120.0], [0.0, 120.0]], &[60.0]).unwrap();
        let fr = frame(300.0, 150.0, 10.0, 280.0, 0.0);
        let spans = divide(&al, &fr);
        let len = al.length();
        assert!((spans[0].s0).abs() < 1e-12 && (spans.last().unwrap().s1 - len).abs() < 1e-9);
        assert!(spans.windows(2).all(|w| (w[0].s1 - w[1].s0).abs() < 1e-12));
        for s in &spans {
            assert!(inside(&al, s, &fr), "{s:?} does not fit");
        }
        assert!((spans.last().unwrap().angle.abs() - PI).abs() < 0.2);
        assert!(spans.iter().any(|s| s.s1 - s.s0 < 250.0), "{spans:?}");
        let low = frame(300.0, 40.0, 10.0, 280.0, 0.0);
        let tight = divide(&al, &low);
        assert!(tight.len() > spans.len(), "{spans:?}\n{tight:?}");
        assert!(tight.iter().all(|s| inside(&al, s, &low)));
    }

    #[test]
    fn match_lines_on_round_stations() {
        let mut al = Alignment::from_pis(&[[0.0, 0.0], [700.0, 300.0], [1500.0, 300.0]], &[400.0]).unwrap();
        al.start = 1234.5;
        let fr = Frame { w: 600.0, h: 300.0, overlap: 20.0, max_len: 560.0, round: 10.0, stations: Stationing::without_equations(1234.5) };
        let spans = divide(&al, &fr);
        assert!(spans.len() >= 3);
        for s in &spans[..spans.len() - 1] {
            let station = 1234.5 + s.s1;
            assert!((station / 10.0 - (station / 10.0).round()).abs() < 1e-9, "{station}");
            assert!(inside(&al, s, &fr));
        }
    }

    #[test]
    fn the_vertical_scale_drops_until_the_profile_fits() {
        let v = fit_vertical(&[Some((0.0, 6.0)), Some((1.0, 3.0))], 100.0, 1000.0, 10.0);
        assert_eq!(v.v, 10.0);
        assert!(v.fits && v.step == 1.0);
        assert_eq!(v.ranges[0], (-1.0, 7.0));
        let v = fit_vertical(&[Some((0.0, 15.0))], 100.0, 1000.0, 10.0);
        assert_eq!(v.v, 5.0);
        let v = fit_vertical(&[Some((0.0, 500.0))], 100.0, 1000.0, 10.0);
        assert!(!v.fits && v.v == 1.0);
    }

    #[test]
    fn scales_papers_and_layout_names() {
        assert_eq!(parse_scale("1:500"), Some(500.0));
        assert_eq!(parse_scale("1000"), Some(1000.0));
        assert_eq!(parse_scale("1/250"), Some(250.0));
        assert_eq!(parse_scale("abc"), None);
        assert_eq!(Paper::parse("a3").unwrap().w, 420.0);
        assert_eq!(layout_name("Rondweg Zuid", "A1", 3), "Rondweg_Zuid_A1_blad_03");
        assert_eq!(layout_name("", "A3", 1), "As_A3_blad_01");
        let l = sheet_layout(&Paper::parse("A1").unwrap());
        assert_eq!((l.plan.x0, l.plan.x1), (l.profile.x0, l.profile.x1));
        assert!(l.plan.y0 > l.profile.y1 + VIEW_TITLE);
        assert_eq!(sheet_layout(&Paper::parse("A3").unwrap()).column.w(), 125.0);
        let s = Samples { s: vec![0.0, 10.0, 20.0], z: vec![Some(1.0), Some(2.0), None] };
        assert_eq!(s.at(5.0), Some(1.5));
        assert_eq!(s.at(15.0), None);
        assert_eq!(s.at(10.0), Some(2.0));
    }
}
