use std::path::{Path, PathBuf};

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use std::collections::HashMap;

use ocs_plugin_api::host::codec::{EntityType, Handle};

use super::{api, rerun, CivielOptions, Ctx, Out};
use crate::bridge;
use crate::compare::{self, Change, Report, Role, Side, State};
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::project;

pub struct Outcome {
    pub report: Report,
    pub csv: Option<PathBuf>,
    pub overlay: usize,
    pub drawn: HashMap<usize, Vec<Handle>>,
    pub f: f64,
    pub seconds: f64,
}

const LISTED: usize = 40;
const PLAIN_DRAWN: usize = 20_000;

const RUN: &str = "vergelijking";

fn overlay_key() -> String {
    rerun::key(RUN, "overlay")
}

pub fn run(opt: &CivielOptions, path: &Path, draw: bool, progress: &dyn Fn(String)) -> Result<Outcome, String> {
    let started = std::time::Instant::now();
    let ctx = Ctx::new(opt)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "ifc" {
        return Err(tr(
            "Een IFC-bestand kan de plugin niet lezen zonder het te importeren. Importeer het eerst in een nieuwe tekening (IFC-import van Open CAD Studio), sla die op en vergelijk daarmee: de objecten houden hun identiteit (GlobalId).",
            "The plugin cannot read an IFC file without importing it. First import it into a new drawing (Open CAD Studio's IFC import), save that and compare with it: the objects keep their identity (GlobalId).",
        )
        .into());
    }
    if !path.is_file() {
        return Err(format!("{}: {}", tr("bestand niet gevonden", "file not found"), path.display()));
    }
    progress(tr("Tekening lezen…", "Reading the drawing…").into());
    let doc = bridge::snapshot()?;
    let own = bridge::target().and_then(|t| t.doc_path).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| tr("deze tekening", "this drawing").into());
    let drawing = crate::identity::DrawingId::read().stored();
    progress(format!("{} {name}…", tr("Lezen:", "Reading:")));
    let (open, other) = match ext.as_str() {
        _ if project::format(path).is_some() => {
            let other = project::read(path)?;
            let other_drawing = crate::identity::drawing_of(&other);
            let namespace = drawing.or(other_drawing).unwrap_or_else(|| crate::identity::file_drawing(&own));
            let f = crate::gis::site::unit_factor_for_insunits(other.header.insertion_units as i64);
            (Side::read(&own, &doc, ctx.f, drawing, namespace), Side::read(&name, &other, f, other_drawing, namespace))
        }
        "ttl" | "orox" => {
            let mut open = Side::read(&own, &doc, ctx.f, drawing, drawing.unwrap_or_else(|| crate::identity::file_drawing(&own)));
            super::riool::as_written_to_gwsw(&mut open);
            (open, super::riool::gwsw_side(path, &ctx)?)
        }
        _ => return Err(format!("{} {name}: {}", tr("Kan niet vergelijken met", "Cannot compare with"), format_args!("{} {} {}", tr("verwacht", "expected"), project::names(), tr("of een GWSW-bestand (.ttl)", "or a GWSW file (.ttl)")))),
    };
    progress(tr("Vergelijken…", "Comparing…").into());
    let report = compare::compare(open, other);
    let seconds = started.elapsed().as_secs_f64();
    let csv = match crate::output::write(&bridge::beside_drawing("vergelijking.csv"), report.csv()) {
        Ok(p) => Some(p),
        Err(e) => {
            progress(e);
            None
        }
    };
    let (overlay, drawn) = if draw && !report.unrelated {
        progress(tr("Overlay tekenen…", "Drawing the overlay…").into());
        draw_overlay(&ctx, &report)?
    } else {
        clear()?;
        (0, HashMap::new())
    };
    Ok(Outcome { report, csv, overlay, drawn, f: ctx.f, seconds })
}

pub fn clear() -> Result<usize, String> {
    let key = overlay_key();
    if rerun::drawn(&key).is_empty() {
        return Ok(0);
    }
    let mut n = 0;
    rerun::replace(tr("Vergelijking wissen", "Clear comparison"), Some(&key), |last| {
        n = last.len();
        Ok(last)
    }, || Ok(()))?;
    Ok(n)
}

fn tool_layer(nl: &str, en: &str, aci: u8) -> LayerSpec {
    LayerSpec { name: tr(nl, en).to_string(), color: aci, rgb: crate::nlcs::color_rgb(aci), true_color: None, lineweight: None, linetype: "CONTINUOUS".into(), object_id: 0 }
}

struct Drawn {
    out: Out,
    owners: Vec<(String, usize, usize)>,
}

impl Drawn {
    fn put(&mut self, row: usize, layer: &LayerSpec, entities: impl IntoIterator<Item = EntityType>) {
        let entities: Vec<EntityType> = entities.into_iter().collect();
        self.owners.push((layer.name.clone(), row, entities.len()));
        self.out.put(layer, entities);
    }

    fn write(self, label: &str) -> Result<(usize, HashMap<usize, Vec<Handle>>), String> {
        let key = overlay_key();
        let Drawn { out, owners } = self;
        let (handles, _, _) = rerun::replace(label, Some(&key), Ok, || if out.is_empty() { Ok(Vec::new()) } else { out.write_handles(label) })?;
        let mut layers: Vec<&str> = Vec::new();
        for (layer, ..) in &owners {
            if !layers.contains(&layer.as_str()) {
                layers.push(layer);
            }
        }
        let mut by_row: HashMap<usize, Vec<Handle>> = HashMap::new();
        let count = handles.len();
        if owners.iter().map(|o| o.2).sum::<usize>() != count {
            return Ok((count, by_row));
        }
        let mut next = handles.into_iter();
        for layer in layers {
            for (_, row, n) in owners.iter().filter(|o| o.0 == layer) {
                by_row.entry(*row).or_default().extend(next.by_ref().take(*n));
            }
        }
        Ok((count, by_row))
    }
}

const NEW: u8 = 3;
const CHANGED: u8 = 30;
const FOLLOWED: u8 = 51;
const BEFORE: u8 = 8;
const REMOVED: u8 = 1;

fn colour_name(aci: u8) -> &'static str {
    match aci {
        NEW => tr("Groen", "Green"),
        CHANGED => tr("Oranje", "Orange"),
        FOLLOWED => tr("Lichtgeel", "Pale yellow"),
        REMOVED => tr("Rood", "Red"),
        _ => tr("Grijs", "Grey"),
    }
}

pub fn not_drawn(o: &Outcome) -> Option<String> {
    let loose = o.report.differing().filter(|r| r.role == Role::Plain).count();
    (loose > PLAIN_DRAWN).then(|| format!("{} {} {} {loose} {}", tr("De overlay is niet compleet: hij toont", "The overlay is not complete: it shows"), PLAIN_DRAWN, tr("van de", "of the"), tr("losse elementen die verschillen. De CSV heeft ze allemaal.", "loose elements that differ. The CSV has them all.")))
}

pub fn colour_key(o: &Outcome) -> String {
    let is_drawn = |change: Change| if o.drawn.is_empty() { o.report.differing().any(|r| r.change == change) } else { o.drawn.keys().any(|row| o.report.rows[*row].change == change) };
    let own = [(Change::New, NEW), (Change::Removed, REMOVED), (Change::Changed, CHANGED), (Change::Followed, FOLLOWED)];
    let own = own.into_iter().filter(|(change, _)| is_drawn(*change)).map(|(change, colour)| format!("{}: {}", colour_name(colour), change.label()));
    let old = (is_drawn(Change::Changed) || is_drawn(Change::Followed)).then(|| format!("{}: {}", colour_name(BEFORE), tr("zoals het hier staat", "as it is here")));
    format!("{}.", own.chain(old).collect::<Vec<_>>().join(" · "))
}

const POINT_MARK_MM: f64 = 1.5;

fn draw_overlay(ctx: &Ctx, report: &Report) -> Result<(usize, HashMap<usize, Vec<Handle>>), String> {
    let new = tool_layer("OI-VERGELIJKING-NIEUW", "OI-COMPARE-NEW", NEW);
    let changed = tool_layer("OI-VERGELIJKING-GEWIJZIGD", "OI-COMPARE-CHANGED", CHANGED);
    let followed = tool_layer("OI-VERGELIJKING-MEEGEWIJZIGD", "OI-COMPARE-FOLLOWED", FOLLOWED);
    let old = tool_layer("OI-VERGELIJKING-OUD", "OI-COMPARE-OLD", BEFORE);
    let removed = tool_layer("OI-VERGELIJKING-VERVALLEN", "OI-COMPARE-REMOVED", REMOVED);
    let text = tool_layer("OI-VERGELIJKING-TEKST", "OI-COMPARE-TEXT", 7);
    let f = ctx.f;
    let mut out = Drawn { out: Out::default(), owners: Vec::new() };
    let lines = |s: &State, layer: &LayerSpec| -> Vec<EntityType> {
        if let (Some((min, max)), Some([x, y])) = (s.extent(), s.centre()) {
            let r = POINT_MARK_MM * ctx.k;
            if (max[0] - min[0]).max(max[1] - min[1]) * f < r {
                let (x, y) = (x * f, y * f);
                let around = (0..=24).map(|i| (i as f64 * std::f64::consts::TAU / 24.0).sin_cos()).map(|(sin, cos)| [x + r * cos, y + r * sin]).collect();
                return crate::emit::polylines(&[(around, false), (vec![[x - r, y], [x + r, y]], false), (vec![[x, y - r], [x, y + r]], false)], &layer.name, 1.0, None);
            }
        }
        let rings: Vec<(Vec<[f64; 2]>, bool)> = s.shapes.values().flat_map(|sh| sh.outline.iter()).filter(|l| l.len() >= 2).map(|l| (l.iter().map(|p| [p[0] * f, p[1] * f]).collect(), false)).collect();
        crate::emit::polylines(&rings, &layer.name, ctx.k, None)
    };
    let mut plain = 0;
    let mut placed: Vec<[f64; 4]> = Vec::new();
    for (i, r) in report.rows.iter().enumerate() {
        if r.change == Change::Unchanged || r.role == Role::Derived {
            continue;
        }
        if r.role == Role::Plain {
            plain += 1;
            if plain > PLAIN_DRAWN {
                continue;
            }
        }
        let (before, after) = (report.before_state(r), report.after_state(r));
        match r.change {
            Change::New => {
                if let Some(s) = after {
                    out.put(i, &new, lines(s, &new));
                }
            }
            Change::Removed => {
                if let Some(s) = before {
                    out.put(i, &removed, lines(s, &removed));
                }
            }
            Change::Changed | Change::Followed => {
                let layer = if r.change == Change::Changed { &changed } else { &followed };
                if let Some(s) = before {
                    out.put(i, &old, lines(s, &old));
                }
                if let Some(s) = after {
                    out.put(i, layer, lines(s, layer));
                }
                if let (Some(m), Some(s)) = (r.moved, before) {
                    if let Some(c) = s.centre() {
                        out.put(i, layer, arrow([c[0] * f, c[1] * f], [(c[0] + m.dx) * f, (c[1] + m.dy) * f], 2.5 * ctx.k, &layer.name));
                    }
                }
            }
            Change::Unchanged => {}
        }
        if r.role == Role::Design {
            let Some((min, max)) = after.or(before).and_then(State::extent) else { continue };
            let first = r.words.iter().find(|w| !w.followed).or(r.words.first()).map(|w| format!(": {}", w.text)).unwrap_or_default();
            let label = format!("{}{first}", r.called());
            let h = 2.0 * ctx.k;
            let (cx, top) = ((min[0] + max[0]) / 2.0 * f, max[1] * f);
            let half = 0.4 * h * label.chars().count() as f64 + h;
            let first_y = top + 2.5 * h;
            let mut y = first_y;
            while placed.iter().any(|b: &[f64; 4]| cx - half < b[2] && b[0] < cx + half && y - 0.7 * h < b[3] && b[1] < y + 0.7 * h) {
                y += 1.5 * h;
            }
            placed.push([cx - half, y - 0.7 * h, cx + half, y + 0.7 * h]);
            if y > first_y {
                out.put(i, &text, crate::emit::polylines(&[(vec![[cx, y - 0.7 * h], [cx, top + 0.5 * h]], false)], &text.name, 1.0, None));
            }
            out.put(i, &text, [left_text([cx - half + h, y - 0.35 * h], &label, h, &text.name)]);
        }
    }
    out.write(tr("Vergelijking", "Comparison"))
}

fn left_text(at: [f64; 2], value: &str, height: f64, layer: &str) -> EntityType {
    let mut e = crate::emit::text(at, value, height, 0.0, layer, None);
    if let EntityType::Text(t) = &mut e {
        t.horizontal_alignment = TextHorizontalAlignment::Left;
        t.vertical_alignment = TextVerticalAlignment::Baseline;
        t.alignment_point = None;
    }
    e
}

fn arrow(from: [f64; 2], to: [f64; 2], head: f64, layer: &str) -> Vec<EntityType> {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let len = dx.hypot(dy);
    if len <= 0.0 {
        return Vec::new();
    }
    let (ux, uy) = (dx / len, dy / len);
    let h = head.min(len / 3.0);
    let side = |s: f64| [to[0] - h * ux + s * h * 0.4 * -uy, to[1] - h * uy + s * h * 0.4 * ux];
    crate::emit::polylines(&[(vec![from, to], false), (vec![side(1.0), to, side(-1.0)], false)], layer, 1.0, None)
}

pub fn message(o: &Outcome) -> String {
    let r = &o.report;
    let mut lines = vec![format!("{} {} {} {}.", tr("Wat er in", "What is different in"), r.after.name, tr("anders is dan in", "from"), r.before.name)];
    lines.extend(r.summary());
    if r.unrelated {
        return lines.join("\n");
    }
    let listed: Vec<_> = r.differing().collect();
    let mut group = None;
    for row in listed.iter().take(LISTED) {
        if group != Some(&row.group) {
            lines.push(format!("— {} —", row.group));
            group = Some(&row.group);
        }
        lines.push(format!("  {} {}{}{}", row.change.label(), row.called(), place(o, row), words(row)));
    }
    if listed.len() > LISTED {
        lines.push(format!("  … {} {}", listed.len() - LISTED, tr("meer in de CSV en het venster", "more in the CSV and the window")));
    }
    if r.count(Role::Derived, Change::Followed) + r.count(Role::Derived, Change::Changed) > 0 {
        lines.push(tr("Afgeleide objecten (labels, profielen, analyses) volgen hun object en staan niet in de lijst.", "Derived objects (labels, profiles, analyses) follow their object and are not listed.").into());
    }
    lines.push(r.plain_text());
    lines.push(r.tolerance_text());
    if let Some(p) = &o.csv {
        lines.push(format!("CSV: {}", p.display()));
    }
    if o.overlay > 0 {
        lines.push(format!("{} {} {} {}", tr("Overlay:", "Overlay:"), o.overlay, tr("elementen op de lagen OI-VERGELIJKING-*.", "entities on the layers OI-COMPARE-*."), overlay_stays()));
        lines.extend(not_drawn(o));
        lines.push(colour_key(o));
    }
    lines.join("\n")
}

fn place(o: &Outcome, row: &compare::Row) -> String {
    let there = o.report.before_state(row).or(o.report.after_state(row)).filter(|_| row.role == Role::Plain).and_then(State::centre);
    there.map(|[x, y]| format!(" {} {:.0},{:.0}", tr("bij", "at"), x * o.f, y * o.f)).unwrap_or_default()
}

pub fn overlay_stays() -> &'static str {
    tr(
        "De overlay blijft in de tekening en wordt mee opgeslagen, tot de volgende vergelijking of Overlay wissen (CIV_COMPARE WISSEN=ja).",
        "The overlay stays in the drawing and is saved with it, until the next comparison or Clear overlay (CIV_COMPARE WISSEN=ja).",
    )
}

pub fn words(row: &compare::Row) -> String {
    let own: Vec<&str> = row.words.iter().filter(|w| !w.followed).map(|w| w.text.as_str()).collect();
    let followed: Vec<&str> = row.words.iter().filter(|w| w.followed).map(|w| w.text.as_str()).collect();
    let mut s = String::new();
    if !own.is_empty() {
        s = format!(": {}", own.join("; "));
    }
    if !followed.is_empty() {
        s.push_str(&format!("{}{} {}", if s.is_empty() { ": " } else { "; " }, tr("meegewijzigd:", "followed:"), followed.join("; ")));
    }
    s
}

pub fn note(o: &Outcome) {
    if let serde_json::Value::Object(m) = o.report.json() {
        for (k, v) in m {
            api::note(&k, v);
        }
    }
    api::note("csv", o.csv.as_ref().map(|p| p.display().to_string()));
    api::note("overlay", o.overlay);
    api::note("seconden", (o.seconds * 1000.0).round() / 1000.0);
}
