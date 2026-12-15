//! The dependency graph of the drawing's derived products: which length
//! profiles and cross sections were made from which axis and which ground,
//! and for cross sections also the BGT surfaces, KLIC lines and survey
//! points they cut, with a fingerprint of each source as it was and how the
//! product was drawn. `CIV_PROFILES_UPDATE` compares the fingerprints with
//! the sources now (for cross sections: what their section lines cut now)
//! and makes again only what a changed source touches, at the same place in
//! the drawing and drawn the same way (an option given to the update
//! changes that); `CIV_PROFILES_UPDATE CONTROLE` only reports. A product
//! whose axis is gone is taken out of the graph and its drawing removed.
//!
//! Open CAD Studio has no reactors, so this is the "only the affected part"
//! of the roadmap without watching every edit. Labels keep their own sources
//! the same way (`CIV_LABELS_UPDATE`).
//!
//! Kept in the drawing as JSON (XRecord `OPENINFRA/GRAAF`).

use ocs_plugin_api::host::codec::{CadDocument, Handle};
use serde::{Deserialize, Serialize};

use super::as_profiel::Alignment;
use super::doorsnede::{self, Cuttable};
use super::{api, CivielOptions};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::tr;

const RECORD: &str = "GRAAF";
/// The ground fingerprint of a ground that could not be read, before why.
const UNREADABLE: &str = "onleesbaar:";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Product {
    /// `lengteprofiel` or `dwarsprofielen`.
    pub soort: String,
    /// The axis (hex handle).
    pub as_handle: String,
    /// Where it was drawn (upper-left corner).
    pub plaats: Option<XY>,
    /// (source, fingerprint): `as:<handle>` and `maaiveld`; for cross
    /// sections also `bgt`, `klic` and `meetpunten`.
    pub bronnen: Vec<(String, String)>,
    /// Its elements (hex handles).
    pub gemaakt: Vec<String>,
    /// Cross sections: where they cut in plan, to find what they cut now.
    /// Absent for length profiles and in graphs stored by earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snijlijnen: Option<Snijlijnen>,
    /// How it was drawn, besides its layout. Absent in graphs stored by
    /// earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tekenwijze: Option<Tekenwijze>,
}

/// The settings that shape a product, besides the layout of cross sections
/// ([`Snijlijnen`]): an update draws it the same way, and reads the ground
/// where it did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tekenwijze {
    /// `STAP`: along the axis (length profile) or across each section (m).
    pub stap: f64,
    /// `OVERHOGING` (length profile) or `DOVERHOGING` (cross sections).
    pub overhoging: f64,
    /// `SCHAAL`.
    pub schaal: f64,
    /// `PERRIJ` (cross sections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perrij: Option<usize>,
    /// `STATUS` and the discipline of its layers.
    pub status: String,
    pub discipline: String,
}

impl Tekenwijze {
    fn of(soort: &str, opt: &CivielOptions) -> Tekenwijze {
        let sections = soort != "lengteprofiel";
        Tekenwijze {
            stap: opt.step,
            overhoging: if sections { opt.section_exaggeration } else { opt.exaggeration },
            schaal: opt.nlcs.scale,
            perrij: sections.then_some(opt.per_row),
            status: opt.nlcs.status.code().into(),
            discipline: opt.nlcs.discipline.clone(),
        }
    }
}

impl Product {
    /// The settings to draw it again with: as it was drawn, except what the
    /// update gives (`given`: the keys of its arguments). A product from
    /// before it kept them: what it does keep (the layout of cross
    /// sections, the exaggeration in a length profile's frame), else `opt`.
    pub fn options(&self, opt: &CivielOptions, given: &[String], doc: &CadDocument) -> CivielOptions {
        let mut o = opt.clone();
        let keep = |k: &str| !given.iter().any(|g| g == k);
        let length = self.soort == "lengteprofiel";
        match &self.tekenwijze {
            Some(t) => {
                if keep("STAP") {
                    o.step = t.stap;
                }
                match (length, keep(if length { "OVERHOGING" } else { "DOVERHOGING" })) {
                    (true, true) => o.exaggeration = t.overhoging,
                    (false, true) => o.section_exaggeration = t.overhoging,
                    _ => {}
                }
                if let (Some(n), true) = (t.perrij, keep("PERRIJ")) {
                    o.per_row = n;
                }
                if keep("SCHAAL") {
                    o.nlcs.scale = t.schaal;
                }
                if let (Some(status), true) = (crate::nlcs::Status::from_code(&t.status), keep("STATUS")) {
                    o.nlcs.status = status;
                }
                o.nlcs.discipline = t.discipline.clone();
            }
            None if length && keep("OVERHOGING") => {
                let frame = self.gemaakt.iter().filter_map(|h| handle(h)).filter_map(|h| doc.get_entity(h)).find(|e| crate::object_data::value(e, "lengteprofiel").is_some());
                if let Some(v) = frame.and_then(|e| crate::object_data::value(e, "overhoging")).and_then(|v| v.trim().parse::<f64>().ok()) {
                    o.exaggeration = v;
                }
            }
            None => {}
        }
        if let Some(sn) = &self.snijlijnen {
            if keep("OM") {
                o.section_every = sn.afstand;
            }
            if keep("LINKS") {
                o.left = sn.links;
            }
            if keep("RECHTS") {
                o.right = sn.rechts;
            }
        }
        o
    }
}

/// How cross sections were laid out along their axis, as `cross_sections`
/// lays them out: one section every `afstand` m and at every tangent point,
/// from `links` m left of the axis to `rechts` m right of it, in a drawing
/// with `eenheid` drawing units per metre.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snijlijnen {
    pub afstand: f64,
    pub links: f64,
    pub rechts: f64,
    pub eenheid: f64,
}

impl Snijlijnen {
    /// The stations of the sections along the axis (drawing units).
    pub fn stations(&self, al: &Alignment) -> Vec<f64> {
        al.stations(self.afstand * self.eenheid, true)
    }

    /// The section line at station `s` in plan (drawing units), from left
    /// to right looking ahead.
    pub fn line(&self, al: &Alignment, s: f64) -> (XY, XY) {
        let f = self.eenheid;
        let (p, dir) = al.at(s);
        let right_n = [dir.sin(), -dir.cos()];
        let plan_at = |d: f64| [p[0] + right_n[0] * d * f, p[1] + right_n[1] * d * f];
        (plan_at(-self.links), plan_at(self.rechts))
    }

    /// All section lines in plan, as `cross_sections` draws them.
    pub fn lines(&self, al: &Alignment) -> Vec<(XY, XY)> {
        self.stations(al).into_iter().map(|s| self.line(al, s)).collect()
    }

    /// Where what the sections cut lies (drawing units, `[x0, y0, x1, y1]`):
    /// around the axis, as wide as the sections plus 2 m (survey points up
    /// to 1 m beside a section).
    pub fn area(&self, al: &Alignment) -> [f64; 4] {
        let (b, m) = (al.bbox(), (self.links.max(self.rechts) + 2.0) * self.eenheid);
        [b[0] - m, b[1] - m, b[2] + m, b[3] + m]
    }
}

fn hex(h: Handle) -> String {
    format!("{:X}", u64::from(h))
}

fn handle(s: &str) -> Option<Handle> {
    u64::from_str_radix(s, 16).ok().map(Handle::from)
}

/// Where a product drawn with `opt` reads the ground in plan (drawing
/// units): exactly where its drawing samples it ([`super::as_profiel::profile_stations`],
/// [`super::as_profiel::section_points`]).
pub(crate) fn samples(al: &Alignment, soort: &str, opt: &CivielOptions) -> Vec<XY> {
    let f = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    if soort == "lengteprofiel" {
        return super::as_profiel::profile_stations(al, opt, f).into_iter().map(|s| al.at(s).0).collect();
    }
    let (layout, offsets) = super::as_profiel::section_layout(opt, f);
    super::as_profiel::section_points(al, &layout, &offsets).into_iter().flat_map(|(_, points, p)| points.into_iter().chain([p])).collect()
}

/// Where a product in the graph reads the ground now, drawn as it was.
pub(crate) fn footprint(doc: &CadDocument, p: &Product) -> Vec<XY> {
    let opt = p.options(&super::settings(), &[], doc);
    handle(&p.as_handle).and_then(|h| doc.get_entity(h)).and_then(Alignment::from_entity).map(|al| samples(&al, &p.soort, &opt)).unwrap_or_default()
}

/// The existing ground as the products read it: the drawing's current
/// deliveries of status B, per place the one on top ([`super::levering::Ground`]),
/// read once for all products.
pub struct Ground(Result<super::levering::Ground, String>);

impl Ground {
    pub fn read(doc: &CadDocument) -> Ground {
        Ground(super::levering::Ground::read(doc, &['B']))
    }

    /// The fingerprint of the ground at `points`: the heights the drawing
    /// takes there, the deliveries that give them (a product names them)
    /// and their height reference. A revision, a change of the order or a
    /// survey that gives other heights there changes it; a survey that
    /// gives none of them does not. A ground that cannot be
    /// read there (height references that differ) is recorded as such: the
    /// product stays in the graph, out of date, and an update refuses
    /// until it can be read. It must never be recorded as if the terrain
    /// came from the web.
    fn fingerprint(&mut self, points: &[XY]) -> String {
        let g = match &mut self.0 {
            Err(e) => return format!("{UNREADABLE}{e}"),
            Ok(g) if g.is_empty() => return "ahn".into(),
            Ok(g) => g,
        };
        g.reset();
        let mut values = vec![points.len() as f64];
        for p in points {
            values.extend(match g.sample(*p) {
                Some((_, z)) => [1.0, z],
                None => [0.0, 0.0],
            });
        }
        match g.check() {
            Ok(reference) => {
                let mut texts = g.used_labels();
                if reference.known() {
                    texts.extend([reference.datum.clone(), reference.system.clone()]);
                }
                super::labels::fingerprint(&values, &texts)
            }
            Err(e) => format!("{UNREADABLE}{e}"),
        }
    }
}

/// The fingerprints of the sources now of a product of kind `soort`
/// drawn with `opt`: the axis's geometry and data, and the ground where it
/// reads it (the TIN in the drawing, else AHN or Terrain Tiles).
pub fn fingerprints(doc: &CadDocument, axis: Handle, soort: &str, opt: &CivielOptions, ground: &mut Ground) -> Option<Vec<(String, String)>> {
    let e = doc.get_entity(axis)?;
    let points = samples(&Alignment::from_entity(e)?, soort, opt);
    Some(vec![(format!("as:{}", hex(axis)), super::labels::entity_fingerprint(e)), ("maaiveld".into(), ground.fingerprint(&points))])
}

/// The record of a product just made from `axis` with `opt`. Cross
/// sections pass their layout and the objects they were cut from: the
/// `bgt`, `klic` and `meetpunten` sources are what the section lines cut
/// of those.
fn product(doc: &CadDocument, soort: &str, axis: Handle, plaats: Option<XY>, opt: &CivielOptions, cut: Option<(Snijlijnen, &[Cuttable])>, made: &[Handle]) -> Option<Product> {
    // JSON writes `inf` (OM=inf) as null, which would make the whole graph
    // unreadable: such cross sections stay unrecorded, so always stale.
    let cut = cut.filter(|(s, _)| [s.afstand, s.links, s.rechts, s.eenheid].iter().all(|v| v.is_finite()));
    let mut bronnen = fingerprints(doc, axis, soort, opt, &mut Ground::read(doc))?;
    if let Some((sn, things)) = cut {
        let lines = doc.get_entity(axis).and_then(Alignment::from_entity).map(|al| sn.lines(&al)).unwrap_or_default();
        bronnen.extend(doorsnede::cut_fingerprints(things, &lines, sn.eenheid));
    }
    Some(Product {
        soort: soort.into(),
        as_handle: hex(axis),
        plaats,
        bronnen,
        gemaakt: made.iter().map(|h| hex(*h)).collect(),
        snijlijnen: cut.map(|(s, _)| s),
        tekenwijze: Some(Tekenwijze::of(soort, opt)),
    })
}

/// The name of a source in a report.
fn source_name(key: &str) -> String {
    match key {
        "maaiveld" => tr("maaiveld", "ground").into(),
        "bgt" => "BGT".into(),
        "klic" => "KLIC".into(),
        "meetpunten" => tr("meetpunten", "survey points").into(),
        _ => tr("as", "axis").into(),
    }
}

pub fn read() -> Vec<Product> {
    bridge::json_record_read(RECORD).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(all: &[Product]) -> Result<(), String> {
    bridge::json_record_write(RECORD, &serde_json::to_string(all).map_err(|e| e.to_string())?)
}

/// The elements of the product of this kind on `axis`, as the graph keeps
/// them: what a product made again replaces.
pub fn made(soort: &str, axis: Handle) -> Vec<Handle> {
    read().into_iter().filter(|p| p.soort == soort && p.as_handle == hex(axis)).flat_map(|p| p.gemaakt).filter_map(|h| handle(&h)).collect()
}

/// Where the product of this kind on `axis` was drawn.
pub fn placed(soort: &str, axis: Handle) -> Option<XY> {
    read().into_iter().find(|p| p.soort == soort && p.as_handle == hex(axis)).and_then(|p| p.plaats)
}

/// Records a product just made with `opt` (replacing the one of the same
/// kind and axis). Cross sections pass their layout and the objects they
/// cut from.
pub fn register(doc: &CadDocument, soort: &str, axis: Handle, plaats: XY, opt: &CivielOptions, cut: Option<(Snijlijnen, &[Cuttable])>, made: &[Handle]) -> Result<(), String> {
    let Some(new) = product(doc, soort, axis, Some(plaats), opt, cut, made) else { return Ok(()) };
    let mut all = read();
    all.retain(|p| !(p.soort == soort && p.as_handle == new.as_handle));
    all.push(new);
    write(&all)
}

/// What changed for each product: `None` up to date, `Some(reason)` stale
/// (an empty reason: the axis is gone). Each is read as it was drawn, the
/// rest from the settings now. Cross sections recorded without their layout
/// are stale: what they cut was not recorded. Cut objects come from `doc`
/// only; [`stale_reading`] also reads them around the axis.
pub fn stale(doc: &CadDocument, products: &[Product]) -> Vec<Option<String>> {
    let opt = super::settings();
    let options: Vec<CivielOptions> = products.iter().map(|p| p.options(&opt, &[], doc)).collect();
    stale_reading(doc, products, &options, &|_| Ok(CadDocument::new())).unwrap_or_default()
}

/// [`stale`] for a drawing that may be too large to share, each product
/// read as drawn with its `options`: `around` gives the objects in an area
/// that `doc` does not hold (`super::read_area`), as `cross_sections` reads
/// them.
fn stale_reading(doc: &CadDocument, products: &[Product], options: &[CivielOptions], around: &dyn Fn([f64; 4]) -> Result<CadDocument, String>) -> Result<Vec<Option<String>>, String> {
    let mut by_units = std::collections::HashMap::new();
    let mut ground = Ground::read(doc);
    products
        .iter()
        .zip(options)
        .map(|(p, opt)| {
            let Some(h) = handle(&p.as_handle) else { return Ok(Some(String::new())) };
            let Some(mut now) = fingerprints(doc, h, &p.soort, opt, &mut ground) else { return Ok(Some(String::new())) };
            if let Some(sn) = &p.snijlijnen {
                let base = by_units.entry(sn.eenheid.to_bits()).or_insert_with(|| doorsnede::cuttables_in(doc, sn.eenheid));
                let (lines, extra) = match doc.get_entity(h).and_then(Alignment::from_entity) {
                    Some(al) => (sn.lines(&al), doorsnede::cuttables_in(&around(sn.area(&al))?, sn.eenheid)),
                    None => (Vec::new(), Vec::new()),
                };
                now.extend(doorsnede::cut_fingerprints(base.iter().chain(&extra), &lines, sn.eenheid));
            }
            Ok(reasons(p, &now))
        })
        .collect()
}

/// Why a product is stale, from its sources now: `None` when it is not.
fn reasons(p: &Product, now: &[(String, String)]) -> Option<String> {
    let changed: Vec<String> = now
        .iter()
        .filter(|(k, v)| !v.starts_with(UNREADABLE) && p.bronnen.iter().find(|(pk, _)| pk == k).is_none_or(|(_, pv)| pv != v))
        .map(|(k, _)| source_name(k))
        .collect();
    let mut out = Vec::new();
    if let Some((_, why)) = now.iter().find_map(|(k, v)| v.strip_prefix(UNREADABLE).map(|why| (k, why))) {
        out.push(format!("{} ({why})", tr("maaiveld niet te lezen", "ground cannot be read")));
    }
    if !changed.is_empty() {
        out.push(format!("{} {}", changed.join(" + "), tr("gewijzigd", "changed")));
    }
    if p.soort == "dwarsprofielen" && p.snijlijnen.is_none() {
        out.push(tr("gesneden objecten niet vastgelegd", "cut objects not recorded").to_string());
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// `CIV_PROFILES_UPDATE [CONTROLE]`. Each product is read, and made again,
/// as it was drawn; what the update is given (`given`: the keys of its
/// options) applies to all it makes again.
pub fn update(opt: &CivielOptions, given: &[String], only_check: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    let products = read();
    if products.is_empty() {
        return Ok(tr("Geen lengte- of dwarsprofielen in de afhankelijkheidsgraaf van deze tekening.", "No length profiles or cross sections in this drawing's dependency graph.").into());
    }
    let axes: Vec<Handle> = products.iter().filter_map(|p| handle(&p.as_handle)).collect();
    let doc = std::sync::Arc::new(super::document(&["tin"], &axes)?);
    let options: Vec<CivielOptions> = products.iter().map(|p| p.options(opt, given, &doc)).collect();
    // As `cross_sections` reads them: the BGT, KLIC and survey points
    // around each axis that a drawing too large to share leaves out.
    let state = stale_reading(&doc, &products, &options, &|area| {
        super::read_area(&doc, area).map_err(|e| format!("{} ({e})", tr("gesneden objecten langs de as zijn niet te lezen", "the cut objects along the axis cannot be read")))
    })?;
    let n_stale = state.iter().filter(|s| s.is_some()).count();
    api::note("producten", products.len());
    api::note("verouderd", n_stale);
    let list: Vec<String> = products
        .iter()
        .zip(&state)
        .filter_map(|(p, s)| s.as_ref().map(|r| format!("{} {} ({})", p.soort, p.as_handle, if r.is_empty() { tr("as verwijderd", "axis removed") } else { r.as_str() })))
        .collect();
    if only_check || n_stale == 0 {
        return Ok(if n_stale == 0 {
            format!("{} {}", products.len(), tr("producten, alle actueel.", "products, all up to date."))
        } else {
            format!("{n_stale}/{} {}: {}", products.len(), tr("verouderd", "out of date"), list.join("; "))
        });
    }
    // Length profiles first: the order the products are made in.
    let mut order: Vec<usize> = (0..products.len()).filter(|i| state[*i].is_some()).collect();
    order.sort_by_key(|i| (products[*i].soort != "lengteprofiel") as u8);
    // Calculate every replacement first. A later calculation error must
    // leave even the earlier products and removed-axis products untouched.
    let mut replacements = Vec::new();
    let mut ground = Ground::read(&doc);
    for &i in &order {
        let (p, opt) = (&products[i], &options[i]);
        progress(format!("{} {} {}…", tr("Bijwerken:", "Updating:"), p.soort, p.as_handle));
        if state[i].as_deref() == Some("") {
            continue;
        }
        let axis = handle(&p.as_handle);
        // Never make a product again, or take it out, on a ground that
        // cannot be read: refuse, and leave everything as it is.
        if let Some(why) = axis.and_then(|h| fingerprints(&doc, h, &p.soort, opt, &mut ground)).and_then(|f| f.into_iter().find_map(|(_, v)| v.strip_prefix(UNREADABLE).map(str::to_owned))) {
            return Err(format!(
                "{} {} {}: {why}. {}",
                tr("Niet bijgewerkt:", "Not updated:"),
                p.soort,
                p.as_handle,
                tr("de profielen blijven staan zoals ze waren.", "the profiles stay as they were.")
            ));
        }
        let prepared = match p.soort.as_str() {
            "lengteprofiel" => super::as_profiel::prepare_length_profile(opt, doc.clone(), axis, p.plaats, progress),
            _ => super::as_profiel::prepare_cross_sections(opt, doc.clone(), axis, p.plaats, progress),
        }?;
        replacements.push((i, prepared));
    }

    let label = tr("Profielen bijwerken", "Update profiles");
    bridge::with_import_undo(label, || {
        let gone: Vec<&Product> = order.iter().filter(|i| state[**i].as_deref() == Some("")).map(|i| &products[*i]).collect();
        let gone_made: Vec<Handle> = gone.iter().flat_map(|p| p.gemaakt.iter().filter_map(|h| handle(h))).collect();
        let which: Vec<usize> = replacements.iter().map(|(i, _)| *i).collect();
        let (written, left) = super::as_profiel::write_profiles(label, replacements.into_iter().map(|(_, p)| p).collect(), &gone_made)?;
        let done: Vec<String> = which.iter().zip(written).map(|(i, w)| format!("{} {}: {w}", products[*i].soort, products[*i].as_handle)).collect();
        let left: std::collections::HashSet<String> = left.into_iter().map(hex).collect();
        let mut all = read();
        let mut kept = 0;
        for p in &gone {
            all.retain(|q| !(q.soort == p.soort && q.as_handle == p.as_handle));
            let mine: Vec<String> = p.gemaakt.iter().filter(|h| left.contains(h.to_uppercase().as_str())).cloned().collect();
            if !mine.is_empty() {
                kept += mine.len();
                all.push(Product { gemaakt: mine, ..(*p).clone() });
            }
        }
        if !gone.is_empty() {
            write(&all)?;
        }
        let mut message = format!(
            "{} {} {}{}. {}",
            done.len(),
            tr("van", "of"),
            products.len(),
            tr(" producten opnieuw gemaakt", " products made again"),
            if gone.is_empty() { String::new() } else { format!("{} {}", gone.len(), tr("met een verwijderde as weggehaald.", "with a removed axis taken out.")) }
        ) + &format!(" {}", done.join(" | "));
        if kept > 0 {
            api::note("niet_verwijderd", kept);
            message.push_str(&format!(
                " {}",
                crate::lang::tr_format!(
                    "{} elementen op een vergrendelde laag blijven staan; een volgende CIV_PROFILES_UPDATE haalt ze weg.",
                    "{} entities on a locked layer stay; a next CIV_PROFILES_UPDATE takes them out.",
                    kept
                )
            ));
        }
        Ok(message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::{EntityType, LwPolyline, Vector2};

    #[test]
    fn changed_axis_is_stale_and_unchanged_is_not() {
        let mut doc = CadDocument::new();
        let mut p = LwPolyline::new();
        p.add_point_with_bulge(Vector2::new(0.0, 0.0), 0.0);
        p.add_point_with_bulge(Vector2::new(100.0, 0.0), 0.0);
        let h = doc.add_entity(EntityType::LwPolyline(p)).unwrap();
        let product = Product { soort: "lengteprofiel".into(), as_handle: hex(h), plaats: None, bronnen: fingerprints(&doc, h, "lengteprofiel", &CivielOptions::default(), &mut Ground::read(&doc)).unwrap(), gemaakt: vec![], snijlijnen: None, tekenwijze: None };
        assert_eq!(stale(&doc, std::slice::from_ref(&product)), vec![None]);
        if let Some(EntityType::LwPolyline(p)) = doc.get_entity_mut(h) {
            p.vertices[1].location.x = 120.0;
        }
        let s = stale(&doc, std::slice::from_ref(&product));
        assert!(matches!(s[0].as_deref(), Some("as gewijzigd" | "axis changed")), "{s:?}");
        let gone = Product { as_handle: "FFFFFF".into(), ..product };
        assert_eq!(stale(&doc, &[gone]), vec![Some(String::new())]);
    }

    /// An entity with Open Infra object data.
    fn with_data(doc: &mut CadDocument, mut e: EntityType, layer: &str, pairs: &[(&str, &str)]) -> Handle {
        e.common_mut().layer = layer.into();
        e.common_mut().extended_data.add_record(super::super::record(&pairs.iter().map(|(k, v)| (*k, v.to_string())).collect::<Vec<_>>()));
        doc.add_entity(e).unwrap()
    }

    fn line(a: [f64; 2], b: [f64; 2]) -> EntityType {
        let mut p = LwPolyline::new();
        p.add_point_with_bulge(Vector2::new(a[0], a[1]), 0.0);
        p.add_point_with_bulge(Vector2::new(b[0], b[1]), 0.0);
        EntityType::LwPolyline(p)
    }

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> EntityType {
        let mut p = LwPolyline::new();
        for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            p.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        p.is_closed = true;
        EntityType::LwPolyline(p)
    }

    fn move_by(doc: &mut CadDocument, h: Handle, dy: f64) {
        if let Some(EntityType::LwPolyline(p)) = doc.get_entity_mut(h) {
            for v in &mut p.vertices {
                v.location.y += dy;
            }
        }
    }

    /// A 100 m axis along y = 0 with a cable 5 m left of it, a far cable,
    /// a BGT surface and a survey point at the section at 40 m, and one
    /// survey point between two sections.
    struct Site {
        doc: CadDocument,
        axis: Handle,
        cable: Handle,
        far: Handle,
        surface: Handle,
        point: Handle,
        between: Handle,
    }

    fn site() -> Site {
        use ocs_plugin_api::host::codec::Point;
        let mut doc = CadDocument::new();
        let axis = doc.add_entity(line([0.0, 0.0], [100.0, 0.0])).unwrap();
        let klic = [("bron", "KLIC"), ("thema", "laagspanning")];
        let cable = with_data(&mut doc, line([-5.0, 5.0], [105.0, 5.0]), "B-OI-KL-ET_LS-G", &klic);
        let far = with_data(&mut doc, line([-5.0, 50.0], [105.0, 50.0]), "B-OI-KL-ET_LS-G", &klic);
        let surface = with_data(&mut doc, rectangle(35.0, -3.0, 45.0, 3.0), "B-XX-VH-GESLOTENVERHARDING_ASFALT-G", &[("bron", "BGT")]);
        let at = |x: f64, y: f64| EntityType::Point(Point::from_coords(x, y, 0.0));
        let point = with_data(&mut doc, at(40.3, 2.0), "N-XX-MEETPUNT-S", &[("puntnummer", "12"), ("code", "KABEL"), ("z", "1.25")]);
        let between = with_data(&mut doc, at(30.0, 2.0), "N-XX-MEETPUNT-S", &[("puntnummer", "13"), ("z", "1.10")]);
        Site { doc, axis, cable, far, surface, point, between }
    }

    /// The record `register` makes of cross sections every 20 m, 10 m left
    /// and right of the axis.
    fn cross_sections_of(doc: &CadDocument, axis: Handle) -> Product {
        let layout = Snijlijnen { afstand: 20.0, links: 10.0, rechts: 10.0, eenheid: 1.0 };
        let opt = CivielOptions { section_every: 20.0, left: 10.0, right: 10.0, ..CivielOptions::default() };
        product(doc, "dwarsprofielen", axis, None, &opt, Some((layout, doorsnede::cuttables(doc).as_slice())), &[]).unwrap()
    }

    /// The record `register` makes of a length profile.
    fn length_profile_of(doc: &CadDocument, axis: Handle) -> Product {
        product(doc, "lengteprofiel", axis, None, &CivielOptions::default(), None, &[]).unwrap()
    }

    fn set_z(doc: &mut CadDocument, h: Handle, z: &str) {
        let e = doc.get_entity_mut(h).unwrap();
        // `add_record` appends: take the old record out first.
        let mut r = e.common_mut().extended_data.remove_record(bridge::XDATA_APP).unwrap();
        for v in &mut r.values {
            if let ocs_plugin_api::host::XDataValue::String(s) = v {
                if s.starts_with("z=") {
                    *s = format!("z={z}");
                }
            }
        }
        e.common_mut().extended_data.add_record(r);
    }

    #[test]
    fn what_the_sections_cut_is_a_source() {
        let s = site();
        let product = cross_sections_of(&s.doc, s.axis);
        assert_eq!(stale(&s.doc, std::slice::from_ref(&product)), vec![None]);
        let check = |doc: &CadDocument, what: &str| {
            let r = stale(doc, std::slice::from_ref(&product));
            assert!(r[0].is_some(), "{what}: still up to date");
            r[0].clone().unwrap()
        };

        // The cable moves 1 m but still crosses every section.
        let mut doc = s.doc.clone();
        move_by(&mut doc, s.cable, 1.0);
        assert!(check(&doc, "moved cable").contains("KLIC"));

        // A new cable across the section at 40 m.
        let mut doc = s.doc.clone();
        with_data(&mut doc, line([38.0, -20.0], [42.0, 20.0]), "B-OI-KL-ET_LS-G", &[("bron", "KLIC"), ("thema", "water")]);
        assert!(check(&doc, "new cable").contains("KLIC"));

        // The BGT surface the section at 40 m runs through.
        let mut doc = s.doc.clone();
        move_by(&mut doc, s.surface, 1.0);
        assert!(check(&doc, "moved surface").contains("BGT"));

        // A survey height corrected.
        let mut doc = s.doc.clone();
        set_z(&mut doc, s.point, "1.40");
        let r = check(&doc, "survey height");
        assert!(r.contains("meetpunten") || r.contains("survey points"), "{r}");

        // What no section cuts stays out of it.
        let mut doc = s.doc.clone();
        move_by(&mut doc, s.far, 1.0);
        set_z(&mut doc, s.between, "1.30");
        assert_eq!(stale(&doc, std::slice::from_ref(&product)), vec![None], "far cable, point between sections");

        // A length profile does not cut anything.
        let length = length_profile_of(&s.doc, s.axis);
        let mut doc = s.doc.clone();
        move_by(&mut doc, s.cable, 1.0);
        assert_eq!(stale(&doc, &[length]), vec![None]);
    }

    #[test]
    fn cross_sections_recorded_without_their_cut_objects_are_stale() {
        // As the graph of version 2026.45.4 stored them: axis and ground only.
        let s = site();
        let axis = super::super::labels::entity_fingerprint(s.doc.get_entity(s.axis).unwrap());
        let json = format!(r#"[{{"soort":"dwarsprofielen","as_handle":"{}","plaats":[0.0,-50.0],"bronnen":[["as:{}","{axis}"],["maaiveld","ahn"]],"gemaakt":["1A"]}},{{"soort":"lengteprofiel","as_handle":"{}","plaats":[0.0,50.0],"bronnen":[["as:{}","{axis}"],["maaiveld","ahn"]],"gemaakt":["2B"]}}]"#, hex(s.axis), hex(s.axis), hex(s.axis), hex(s.axis));
        let old: Vec<Product> = serde_json::from_str(&json).expect("an old graph still reads");
        assert_eq!(old.len(), 2);
        assert_eq!(old[0].gemaakt, vec!["1A".to_string()]);
        let r = stale(&s.doc, &old);
        assert!(r[0].is_some(), "cross sections without their cut objects: {r:?}");
        assert!(matches!(r[0].as_deref(), Some("gesneden objecten niet vastgelegd" | "cut objects not recorded")), "{r:?}");
        assert_eq!(r[1], None, "a length profile needs nothing new");
    }

    #[test]
    fn an_infinite_layout_keeps_the_graph_readable() {
        // OM=inf gives cross sections at the ends only; JSON has no inf.
        let s = site();
        let layout = Snijlijnen { afstand: f64::INFINITY, links: 10.0, rechts: 10.0, eenheid: 1.0 };
        let p = product(&s.doc, "dwarsprofielen", s.axis, None, &CivielOptions::default(), Some((layout, doorsnede::cuttables(&s.doc).as_slice())), &[]).unwrap();
        let back: Vec<Product> = serde_json::from_str(&serde_json::to_string(&[p]).unwrap()).expect("the graph still reads");
        assert_eq!(back.len(), 1);
        assert!(stale(&s.doc, &back)[0].is_some());
    }
}
