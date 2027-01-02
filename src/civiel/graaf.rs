use ocs_plugin_api::host::codec::{CadDocument, Handle};
use serde::{Deserialize, Serialize};

use super::as_profiel::{Alignment, SectionStands};
use super::doorsnede::{self, Cuttable};
use super::levering::Terrains;
use super::riool_in_profiel::Sewers;
use super::{afgeleid, api, CivielOptions, GivenGround, LaidOn, ProjectArea};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::{tr, tr_format as trf};

const RECORD: &str = "GRAAF";
pub(super) const UNREADABLE: &str = "onleesbaar:";
const LENGTH: &str = "lengteprofiel";
const SECTIONS: &str = "dwarsprofielen";
const OBJECTS: &str = "objecten";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Product {
    pub soort: String,
    pub as_handle: String,
    pub plaats: Option<XY>,
    pub bronnen: Vec<(String, String)>,
    pub gemaakt: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snijlijnen: Option<Snijlijnen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tekenwijze: Option<Tekenwijze>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maaiveld_bron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maaiveld_plaats: Option<ProjectArea>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tekenwijze {
    pub stap: f64,
    pub overhoging: f64,
    pub schaal: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perrij: Option<usize>,
    pub status: String,
    pub discipline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grond: Option<GivenGround>,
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
            grond: opt.grond.filter(|g| *g != GivenGround::Auto),
        }
    }
}

impl Product {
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
                o.grond = t.grond;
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snijlijnen {
    pub afstand: f64,
    pub links: f64,
    pub rechts: f64,
    pub eenheid: f64,
}

impl Snijlijnen {
    pub fn stations(&self, al: &Alignment) -> Vec<f64> {
        al.stations(self.afstand * self.eenheid, true)
    }

    pub fn line(&self, al: &Alignment, s: f64) -> (XY, XY) {
        let f = self.eenheid;
        let (p, dir) = al.at(s);
        let right_n = [dir.sin(), -dir.cos()];
        let plan_at = |d: f64| [p[0] + right_n[0] * d * f, p[1] + right_n[1] * d * f];
        (plan_at(-self.links), plan_at(self.rechts))
    }

    pub fn lines(&self, al: &Alignment) -> Vec<(XY, XY)> {
        self.stations(al).into_iter().map(|s| self.line(al, s)).collect()
    }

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

pub(crate) fn samples(al: &Alignment, soort: &str, opt: &CivielOptions) -> Vec<XY> {
    let f = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    if soort == "lengteprofiel" {
        return super::as_profiel::profile_stations(al, opt, f).into_iter().map(|s| al.at(s).0).collect();
    }
    let (layout, offsets) = super::as_profiel::section_layout(opt, f);
    super::as_profiel::section_points(al, &layout, &offsets).into_iter().flat_map(|(_, points, p)| points.into_iter().chain([p])).collect()
}

pub(crate) fn footprint(doc: &CadDocument, p: &Product) -> Vec<XY> {
    let opt = p.options(&super::settings(), &[], doc);
    handle(&p.as_handle).and_then(|h| doc.get_entity(h)).and_then(Alignment::from_entity).map(|al| samples(&al, &p.soort, &opt)).unwrap_or_default()
}

pub struct Ground(Result<super::levering::Ground, String>);

impl Ground {
    pub fn of(terrains: &Terrains) -> Ground {
        Ground(terrains.ground(&['B']))
    }

    pub(super) fn fingerprint(&mut self, points: &[XY]) -> String {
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

pub fn fingerprints(doc: &CadDocument, axis: Handle, soort: &str, opt: &CivielOptions, ground: &mut Ground) -> Option<Vec<(String, String)>> {
    let e = doc.get_entity(axis)?;
    let points = samples(&Alignment::from_entity(e)?, soort, opt);
    Some(vec![(format!("as:{}", hex(axis)), super::labels::entity_fingerprint(e)), ("maaiveld".into(), if opt.grond == Some(GivenGround::Ahn) { "ahn".into() } else { ground.fingerprint(&points) })])
}

fn product(terrains: &Terrains, soort: &str, axis: Handle, plaats: Option<XY>, opt: &CivielOptions, cut: Option<(Snijlijnen, &[Cuttable])>, objects: Option<&str>, ground: Option<String>, made: &[Handle]) -> Option<Product> {
    let cut = cut.filter(|(s, _)| [s.afstand, s.links, s.rechts, s.eenheid].iter().all(|v| v.is_finite()));
    let doc = terrains.doc;
    let mut bronnen = fingerprints(doc, axis, soort, opt, &mut Ground::of(terrains))?;
    if let (Some((sn, things)), true) = (cut, soort != LENGTH) {
        let lines = doc.get_entity(axis).and_then(Alignment::from_entity).map(|al| sn.lines(&al)).unwrap_or_default();
        bronnen.extend(doorsnede::cut_fingerprints(things, &lines, sn.eenheid));
    }
    bronnen.extend(objects.map(|fp| (OBJECTS.to_string(), fp.to_string())));
    Some(Product {
        soort: soort.into(),
        as_handle: hex(axis),
        plaats,
        bronnen,
        gemaakt: made.iter().map(|h| hex(*h)).collect(),
        snijlijnen: cut.map(|(s, _)| s),
        tekenwijze: Some(Tekenwijze::of(soort, opt)),
        maaiveld_plaats: ground.as_ref().and(bridge::site()).and_then(|site| ProjectArea::of(&site)),
        maaiveld_bron: ground,
    })
}

fn source_name(key: &str) -> String {
    match key {
        "maaiveld" => tr("maaiveld", "ground").into(),
        "bgt" => "BGT".into(),
        "klic" => "KLIC".into(),
        "meetpunten" => tr("meetpunten", "survey points").into(),
        OBJECTS => tr("objecten", "objects").into(),
        _ => tr("as", "axis").into(),
    }
}

pub fn read() -> Vec<Product> {
    bridge::json_record_read(RECORD).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(all: &[Product]) -> Result<(), String> {
    bridge::json_record_write(RECORD, &serde_json::to_string(all).map_err(|e| e.to_string())?)
}

pub fn made(soort: &str, axis: Handle) -> Vec<Handle> {
    read().into_iter().filter(|p| p.soort == soort && p.as_handle == hex(axis)).flat_map(|p| p.gemaakt).filter_map(|h| handle(&h)).collect()
}

pub fn placed(soort: &str, axis: Handle) -> Option<XY> {
    read().into_iter().find(|p| p.soort == soort && p.as_handle == hex(axis)).and_then(|p| p.plaats)
}

fn product_of(soort: &str, axis: Handle) -> Option<Product> {
    read().into_iter().find(|p| p.soort == soort && p.as_handle == hex(axis))
}

pub(super) fn laid_on(soort: &str, axis: Handle) -> Result<LaidOn, String> {
    match product_of(soort, axis) {
        None => Ok(LaidOn::default()),
        Some(Product { maaiveld_bron: Some(name), maaiveld_plaats, .. }) => Ok(LaidOn { names: [name].into(), areas: maaiveld_plaats.into_iter().collect(), ..LaidOn::default() }),
        Some(p) => Ok(LaidOn { before_names: false, ..LaidOn::drawn(&p.gemaakt.iter().filter_map(|h| handle(h)).collect::<Vec<_>>())? }),
    }
}

pub(super) fn all_laid_on() -> Vec<LaidOn> {
    read().iter().filter_map(|p| laid_on(&p.soort, handle(&p.as_handle)?).ok()).collect()
}

pub(super) fn laid_along(axis: Handle) -> Result<LaidOn, String> {
    Ok(laid_on(LENGTH, axis)?.or(laid_on(SECTIONS, axis)?))
}

pub(super) fn ahn_asked_for_long_section(axis: Handle) -> Option<GivenGround> {
    let drawn_here = laid_on(LENGTH, axis).is_ok_and(|was| was.names_the_ground_here(bridge::site().as_ref()));
    product_of(LENGTH, axis)?.tekenwijze?.grond.filter(|g| *g == GivenGround::Ahn && drawn_here)
}

pub fn register(terrains: &Terrains, soort: &str, axis: Handle, plaats: XY, opt: &CivielOptions, cut: Option<(Snijlijnen, &[Cuttable])>, objects: Option<&str>, ground: Option<String>, made: &[Handle]) -> Result<(), String> {
    let Some(new) = product(terrains, soort, axis, Some(plaats), opt, cut, objects, ground, made) else { return Ok(()) };
    let mut all = read();
    all.retain(|p| !(p.soort == soort && p.as_handle == new.as_handle));
    all.push(new);
    write(&all)
}

pub fn stale(doc: &CadDocument, products: &[Product]) -> Vec<Option<String>> {
    let opt = super::settings();
    let options: Vec<CivielOptions> = products.iter().map(|p| p.options(&opt, &[], doc)).collect();
    stale_reading(&Terrains::of(doc), products, &options, &|_| Ok(CadDocument::new())).unwrap_or_default()
}

fn stale_reading(terrains: &Terrains, products: &[Product], options: &[CivielOptions], around: &dyn Fn([f64; 4]) -> Result<CadDocument, String>) -> Result<Vec<Option<String>>, String> {
    let doc = terrains.doc;
    let mut by_units = std::collections::HashMap::new();
    let mut ground = Ground::of(terrains);
    let unit = bridge::target().map_or(1.0, |t| t.unit_factor);
    products
        .iter()
        .zip(options)
        .map(|(p, opt)| {
            let Some(h) = handle(&p.as_handle) else { return Ok(Some(String::new())) };
            let Some(mut now) = fingerprints(doc, h, &p.soort, opt, &mut ground) else { return Ok(Some(String::new())) };
            let recorded = p.snijlijnen.or_else(|| (p.soort == LENGTH).then(|| super::as_profiel::section_layout(opt, unit).0));
            if let Some(sn) = &recorded {
                let along = doc.get_entity(h).and_then(Alignment::from_entity).map(|al| Ok::<_, String>((sn.lines(&al), sn.area(&al), around(sn.area(&al))?))).transpose()?;
                if p.soort != LENGTH {
                    let base = by_units.entry(sn.eenheid.to_bits()).or_insert_with(|| doorsnede::cuttables_in(doc, sn.eenheid));
                    let (lines, extra) = along.as_ref().map(|(lines, _, near)| (lines.as_slice(), doorsnede::cuttables_in(near, sn.eenheid))).unwrap_or_default();
                    now.extend(doorsnede::cut_fingerprints(base.iter().chain(&extra), lines, sn.eenheid));
                }
                let objects = along.as_ref().map(|(_, area, near)| Ok::<_, String>(doorsnede::objects_fingerprint(&doorsnede::things_along(doc, near, *area), &Sewers::read(doc, near, *area, sn.eenheid)?))).transpose()?.flatten();
                if objects.is_some() || p.bronnen.iter().any(|(k, _)| k == OBJECTS) {
                    now.push((OBJECTS.into(), objects.unwrap_or_default()));
                }
            }
            Ok(reasons(p, &now))
        })
        .collect()
}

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

pub fn update(opt: &CivielOptions, given: &[String], only_check: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    let products = read();
    let named: Vec<Handle> = products.iter().filter_map(|p| handle(&p.as_handle)).chain(afgeleid::objects_drawn_from()).collect();
    let drawing = super::drawing(&["tin", "ontwerpprofiel", "corridor", "kruispunt", "rotonde", "riool"], &named)?;
    let doc = &drawing.doc;
    let terrains = Terrains::of(doc);
    let others = afgeleid::state(&terrains, opt)?;
    let total = products.len() + others.total;
    if total == 0 {
        return Ok(tr("Geen lengte- of dwarsprofielen in de afhankelijkheidsgraaf van deze tekening.", "No length profiles or cross sections in this drawing's dependency graph.").into());
    }
    let options: Vec<CivielOptions> = products.iter().map(|p| p.options(opt, given, doc)).collect();
    let state = stale_reading(&terrains, &products, &options, &|area| {
        drawing.missing_in(area).map_err(|e| format!("{} ({e})", tr("gesneden objecten langs de as zijn niet te lezen", "the cut objects along the axis cannot be read")))
    })?;
    let n_stale = state.iter().filter(|s| s.is_some()).count();
    api::note("producten", total);
    api::note("verouderd", n_stale + others.stale.len());
    api::note("zelf_opnieuw_tekenen", others.stale.iter().map(|(name, why)| serde_json::json!({"naam": name, "reden": why})).collect::<Vec<_>>());
    api::note("niet_vastgelegd", others.unrecorded.clone());
    let mut rest = String::new();
    if !others.stale.is_empty() {
        rest.push_str(&format!(" {} {}.", tr("Verouderd en zelf opnieuw te tekenen:", "Out of date, to be drawn again by you:"), others.stale_list().join("; ")));
    }
    if !others.unrecorded.is_empty() {
        rest.push_str(&format!(
            " {} {}.",
            tr("Niet vastgelegd waarmee dit is getekend, dus niet te zeggen of het nog klopt:", "Not recorded what this was drawn from, so whether it is still right cannot be said:"),
            others.unrecorded.join("; ")
        ));
    }
    rest.push_str(&super::kerbs::left_in_the_drawing());
    let axis_of = |i: usize| handle(&products[i].as_handle).and_then(|h| doc.get_entity(h)).and_then(super::as_profiel::as_drawn);
    let sections: Vec<usize> = (0..products.len()).filter(|i| products[*i].soort == "lengteprofiel" && axis_of(*i).is_some()).collect();
    let mut beside_their_design = Vec::new();
    let mut design_stays = Vec::new();
    let mut design_edited_in = Vec::new();
    if !sections.is_empty() {
        let drawn = super::document(&["lengteprofiel", "ontwerpprofiel"], &named)?;
        for i in sections {
            let Some((al, axis, _)) = axis_of(i) else { continue };
            match super::as_profiel::section_stands(&drawn, axis, &al.name) {
                SectionStands::Whole { design_edited } => design_edited_in.extend(design_edited.then_some(i)),
                SectionStands::Broken(why) => {
                    design_stays.push(i);
                    rest.push_str(&trf!(" Let op: {why}.", " Note: {why}."));
                }
                SectionStands::BesideItsDesign => {
                    if only_check {
                        rest.push_str(&trf!(
                            " Het ontwerpprofiel van {} staat niet in zijn lengteprofiel; CIV_PROFILES_UPDATE tekent het erin.",
                            " The design profile of {} does not stand in its long section; CIV_PROFILES_UPDATE draws it there.",
                            al.name
                        ));
                    }
                    beside_their_design.push(i);
                }
            }
        }
    }
    api::note("ontwerp_buiten_lengteprofiel", beside_their_design.iter().map(|i| products[*i].as_handle.clone()).collect::<Vec<_>>());
    let nothing_to_draw = n_stale == 0 && beside_their_design.is_empty();
    if nothing_to_draw && rest.is_empty() {
        return Ok(format!("{total} {}", tr("producten, alle actueel.", "products, all up to date.")));
    }
    if only_check || nothing_to_draw {
        let list: Vec<String> = products
            .iter()
            .zip(&state)
            .filter_map(|(p, s)| s.as_ref().map(|r| format!("{} {} ({})", p.soort, p.as_handle, if r.is_empty() { tr("as verwijderd", "axis removed") } else { r.as_str() })))
            .collect();
        let count = format!("{}/{total} {}", n_stale + others.stale.len(), tr("verouderd", "out of date"));
        return Ok(if list.is_empty() { format!("{count}.{rest}") } else { format!("{count}: {}.{rest}", list.join("; ")) });
    }
    let mut order: Vec<usize> = (0..products.len()).filter(|i| state[*i].is_some()).collect();
    order.sort_by_key(|i| (products[*i].soort != "lengteprofiel") as u8);
    let mut replacements = Vec::new();
    let mut ground = Ground::of(&terrains);
    for &i in &order {
        let (p, opt) = (&products[i], &options[i]);
        progress(format!("{} {} {}…", tr("Bijwerken:", "Updating:"), p.soort, p.as_handle));
        let Some(line) = axis_of(i) else { continue };
        if let Some(why) = fingerprints(doc, line.1, &p.soort, opt, &mut ground).and_then(|f| f.into_iter().find_map(|(_, v)| v.strip_prefix(UNREADABLE).map(str::to_owned))) {
            return Err(format!(
                "{} {} {}: {why}. {}",
                tr("Niet bijgewerkt:", "Not updated:"),
                p.soort,
                p.as_handle,
                tr("de profielen blijven staan zoals ze waren.", "the profiles stay as they were.")
            ));
        }
        let prepared = match p.soort.as_str() {
            "lengteprofiel" => super::as_profiel::prepare_length_profile(opt, &drawing, &terrains, line, None, progress),
            _ => super::as_profiel::prepare_cross_sections(opt, &drawing, &terrains, line, p.plaats, progress),
        }?;
        replacements.push((i, prepared));
    }

    let label = tr("Profielen bijwerken", "Update profiles");
    bridge::with_import_undo(label, || {
        let gone: Vec<&Product> = order.iter().filter(|i| state[**i].as_deref() == Some("")).map(|i| &products[*i]).collect();
        let gone_made: Vec<Handle> = gone.iter().flat_map(|p| p.gemaakt.iter().filter_map(|h| handle(h))).collect();
        let mut in_their_section = String::new();
        for &i in beside_their_design.iter().filter(|i| state[**i].is_none()) {
            let Some((al, axis, _)) = axis_of(i) else { continue };
            in_their_section.push_str(&trf!(" Lengteprofiel van {}:{}", " Long section of {}:{}", al.name, super::as_profiel::bring_design_into_section(&options[i], &al, axis, false)?));
        }
        if order.is_empty() {
            return Ok(format!("{total} {}{in_their_section}{rest}", tr("producten, alle actueel.", "products, all up to date.")));
        }
        let which: Vec<usize> = replacements.iter().map(|(i, _)| *i).collect();
        let (written, left) = super::as_profiel::write_profiles(label, replacements.into_iter().map(|(_, p)| p).collect(), &gone_made, &terrains)?;
        let mut done = Vec::new();
        for (i, mut said) in which.iter().zip(written) {
            if let Some((al, axis, _)) = axis_of(*i).filter(|_| products[*i].soort == "lengteprofiel" && !design_stays.contains(i)) {
                said.push_str(&super::as_profiel::bring_design_into_section(&options[*i], &al, axis, design_edited_in.contains(i))?);
            }
            done.push(format!("{} {}: {said}", products[*i].soort, products[*i].as_handle));
        }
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
        message.push_str(&in_their_section);
        message.push_str(&rest);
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
        let product = Product { soort: "lengteprofiel".into(), as_handle: hex(h), plaats: None, bronnen: fingerprints(&doc, h, "lengteprofiel", &CivielOptions::default(), &mut Ground::of(&Terrains::of(&doc))).unwrap(), gemaakt: vec![], snijlijnen: None, tekenwijze: None, maaiveld_bron: None, maaiveld_plaats: None };
        assert_eq!(stale(&doc, std::slice::from_ref(&product)), vec![None]);
        if let Some(EntityType::LwPolyline(p)) = doc.get_entity_mut(h) {
            p.vertices[1].location.x = 120.0;
        }
        let s = stale(&doc, std::slice::from_ref(&product));
        assert!(matches!(s[0].as_deref(), Some("as gewijzigd" | "axis changed")), "{s:?}");
        let gone = Product { as_handle: "FFFFFF".into(), ..product };
        assert_eq!(stale(&doc, &[gone]), vec![Some(String::new())]);
    }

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

    fn cross_sections_of(doc: &CadDocument, axis: Handle) -> Product {
        let layout = Snijlijnen { afstand: 20.0, links: 10.0, rechts: 10.0, eenheid: 1.0 };
        let opt = CivielOptions { section_every: 20.0, left: 10.0, right: 10.0, ..CivielOptions::default() };
        product(&Terrains::of(doc), "dwarsprofielen", axis, None, &opt, Some((layout, doorsnede::cuttables(doc).as_slice())), None, None, &[]).unwrap()
    }

    fn length_profile_of(doc: &CadDocument, axis: Handle) -> Product {
        product(&Terrains::of(doc), "lengteprofiel", axis, None, &CivielOptions::default(), None, None, None, &[]).unwrap()
    }

    fn set_z(doc: &mut CadDocument, h: Handle, z: &str) {
        let e = doc.get_entity_mut(h).unwrap();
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

        let mut doc = s.doc.clone();
        move_by(&mut doc, s.cable, 1.0);
        assert!(check(&doc, "moved cable").contains("KLIC"));

        let mut doc = s.doc.clone();
        with_data(&mut doc, line([38.0, -20.0], [42.0, 20.0]), "B-OI-KL-ET_LS-G", &[("bron", "KLIC"), ("thema", "water")]);
        assert!(check(&doc, "new cable").contains("KLIC"));

        let mut doc = s.doc.clone();
        move_by(&mut doc, s.surface, 1.0);
        assert!(check(&doc, "moved surface").contains("BGT"));

        let mut doc = s.doc.clone();
        set_z(&mut doc, s.point, "1.40");
        let r = check(&doc, "survey height");
        assert!(r.contains("meetpunten") || r.contains("survey points"), "{r}");

        let mut doc = s.doc.clone();
        move_by(&mut doc, s.far, 1.0);
        set_z(&mut doc, s.between, "1.30");
        assert_eq!(stale(&doc, std::slice::from_ref(&product)), vec![None], "far cable, point between sections");

        let length = length_profile_of(&s.doc, s.axis);
        let mut doc = s.doc.clone();
        move_by(&mut doc, s.cable, 1.0);
        assert_eq!(stale(&doc, &[length]), vec![None]);
    }

    #[test]
    fn cross_sections_recorded_without_their_cut_objects_are_stale() {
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
        let s = site();
        let layout = Snijlijnen { afstand: f64::INFINITY, links: 10.0, rechts: 10.0, eenheid: 1.0 };
        let p = product(&Terrains::of(&s.doc), "dwarsprofielen", s.axis, None, &CivielOptions::default(), Some((layout, doorsnede::cuttables(&s.doc).as_slice())), None, None, &[]).unwrap();
        let back: Vec<Product> = serde_json::from_str(&serde_json::to_string(&[p]).unwrap()).expect("the graph still reads");
        assert_eq!(back.len(), 1);
        assert!(stale(&s.doc, &back)[0].is_some());
    }
}
