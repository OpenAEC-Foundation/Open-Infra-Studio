//! `CIV_COMPARE`: what is different in another version of the drawing (a
//! DWG or DXF, or a GWSW file that came back) from the open drawing.
//!
//! The comparison itself ([`crate::compare`]) knows no file formats: each
//! format gives states with an identity. This module reads the other
//! version, writes the list (command result, JSON, CSV) and draws the
//! overlay: new, changed (old and new place) and removed objects on tool
//! layers of their own, replaced by the next comparison and cleared with
//! `WISSEN=ja`. The open drawing itself is read only.

use std::path::{Path, PathBuf};

use ocs_plugin_api::host::codec::{CadDocument, DwgReader, DxfReader, EntityType};

use super::{api, rerun, CivielOptions, Ctx, Out};
use crate::bridge;
use crate::compare::{self, Change, Report, Role, Side, State};
use crate::lang::tr;
use crate::nlcs::LayerSpec;

/// What one comparison gave.
pub struct Outcome {
    pub report: Report,
    /// The CSV beside the drawing.
    pub csv: Option<PathBuf>,
    /// Entities in the overlay.
    pub overlay: usize,
    /// Drawing units per metre of the open drawing.
    pub f: f64,
    /// Seconds spent reading and comparing.
    pub seconds: f64,
}

/// The rows the command line lists; the rest are in the CSV and the window.
const LISTED: usize = 40;
/// Plain entities drawn in the overlay at most: the rest only counted.
const PLAIN_DRAWN: usize = 20_000;

const RUN: &str = "vergelijking";

fn overlay_key() -> String {
    rerun::key(RUN, "overlay")
}

/// Compare the open drawing with the file at `path`; draw the overlay when
/// `draw`.
pub fn run(opt: &CivielOptions, path: &Path, draw: bool, progress: &dyn Fn(String)) -> Result<Outcome, String> {
    let started = std::time::Instant::now();
    let ctx = Ctx::new(opt)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "ifc" {
        return Err(tr(
            "Een IFC-bestand kan de plugin niet lezen zonder het te importeren. Importeer het eerst in een nieuwe tekening (IFC-import van Open CAD Studio), sla die op als DWG en vergelijk met die DWG: de objecten houden hun identiteit (GlobalId).",
            "The plugin cannot read an IFC file without importing it. First import it into a new drawing (Open CAD Studio's IFC import), save that as a DWG and compare with that DWG: the objects keep their identity (GlobalId).",
        )
        .into());
    }
    if !path.is_file() {
        return Err(format!("{}: {}", tr("bestand niet gevonden", "file not found"), path.display()));
    }
    progress(tr("Tekening lezen…", "Reading the drawing…").into());
    let open = read_open(&ctx)?;
    progress(format!("{} {name}…", tr("Lezen:", "Reading:")));
    let other = match ext.as_str() {
        "dwg" | "dxf" => {
            let doc = read_file(path, &ext)?;
            let f = crate::gis::site::unit_factor_for_insunits(doc.header.insertion_units as i64);
            Side::read(&name, &doc, f, crate::identity::drawing_of(&doc))
        }
        "ttl" | "orox" => super::riool::gwsw_side(path, &ctx)?,
        _ => return Err(format!("{} {name}: {}", tr("Kan niet vergelijken met", "Cannot compare with"), tr("verwacht een DWG, DXF of GWSW-bestand (.ttl)", "expected a DWG, DXF or GWSW file (.ttl)"))),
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
    let overlay = if draw && !report.unrelated {
        progress(tr("Overlay tekenen…", "Drawing the overlay…").into());
        draw_overlay(&ctx, &report)?
    } else {
        0
    };
    Ok(Outcome { report, csv, overlay, f: ctx.f, seconds })
}

/// The open drawing as states. It keeps its UUID once an IFC export gave it one.
fn read_open(ctx: &Ctx) -> Result<Side, String> {
    let doc = bridge::snapshot()?;
    let name = bridge::target().and_then(|t| t.doc_path).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| tr("deze tekening", "this drawing").into());
    Ok(Side::read(&name, &doc, ctx.f, crate::identity::DrawingId::read().stored()))
}

fn read_file(path: &Path, ext: &str) -> Result<CadDocument, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    if ext == "dwg" {
        DwgReader::from_file(path).map_err(|e| fail(&e))?.read().map(Into::into).map_err(|e| fail(&e))
    } else {
        DxfReader::from_file(path).map_err(|e| fail(&e))?.read().map(Into::into).map_err(|e| fail(&e))
    }
}

/// Remove the overlay of the last comparison.
pub fn clear() -> Result<usize, String> {
    let key = overlay_key();
    let earlier = rerun::drawn(&key);
    let n = earlier.len();
    rerun::replace(tr("Vergelijking wissen", "Clear comparison"), Some(&key), earlier, || Ok(()))?;
    Ok(n)
}

fn tool_layer(nl: &str, en: &str, aci: u8) -> LayerSpec {
    LayerSpec { name: tr(nl, en).to_string(), color: aci, rgb: crate::nlcs::color_rgb(aci), true_color: None, lineweight: None, linetype: "CONTINUOUS".into(), object_id: 0 }
}

/// Draw the overlay in place of the last one: the outline of each object
/// that differs, on a layer per kind of change, the old place of a changed
/// object beside its new one with an arrow for a move, and the name and
/// first words of each listed object.
fn draw_overlay(ctx: &Ctx, report: &Report) -> Result<usize, String> {
    let new = tool_layer("OI-VERGELIJKING-NIEUW", "OI-COMPARE-NEW", 3);
    let changed = tool_layer("OI-VERGELIJKING-GEWIJZIGD", "OI-COMPARE-CHANGED", 30);
    let followed = tool_layer("OI-VERGELIJKING-GEVOLGD", "OI-COMPARE-FOLLOWED", 51);
    let old = tool_layer("OI-VERGELIJKING-OUD", "OI-COMPARE-OLD", 8);
    let removed = tool_layer("OI-VERGELIJKING-VERVALLEN", "OI-COMPARE-REMOVED", 1);
    let text = tool_layer("OI-VERGELIJKING-TEKST", "OI-COMPARE-TEXT", 7);
    let f = ctx.f;
    let mut out = Out::default();
    let lines = |s: &State, layer: &LayerSpec| -> Vec<EntityType> {
        let rings: Vec<(Vec<[f64; 2]>, bool)> = s.shapes.values().flat_map(|sh| sh.outline.iter()).filter(|l| l.len() >= 2).map(|l| (l.iter().map(|p| [p[0] * f, p[1] * f]).collect(), false)).collect();
        crate::emit::polylines(&rings, &layer.name, ctx.k, None)
    };
    let mut plain = 0;
    let mut placed: Vec<[f64; 4]> = Vec::new();
    for r in &report.rows {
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
                    out.put(&new, lines(s, &new));
                }
            }
            Change::Removed => {
                if let Some(s) = before {
                    out.put(&removed, lines(s, &removed));
                }
            }
            Change::Changed | Change::Followed => {
                let layer = if r.change == Change::Changed { &changed } else { &followed };
                if let Some(s) = after {
                    out.put(layer, lines(s, layer));
                }
                if let Some(s) = before {
                    out.put(&old, lines(s, &old));
                }
                if let (Some(m), Some(s)) = (r.moved, before) {
                    if let Some(c) = s.centre() {
                        out.put(layer, arrow([c[0] * f, c[1] * f], [(c[0] + m.dx) * f, (c[1] + m.dy) * f], 2.5 * ctx.k, &layer.name));
                    }
                }
            }
            Change::Unchanged => {}
        }
        if r.role == Role::Design {
            let Some((min, max)) = after.or(before).and_then(State::extent) else { continue };
            let first = r.words.iter().find(|w| !w.followed).or(r.words.first()).map(|w| format!(": {}", w.text)).unwrap_or_default();
            let label = format!("{} {}{first}", compare::kind_label(&r.kind), r.name);
            // Centred above the object, clear of its own name and level
            // labels, and higher still while it would cover another
            // comparison label; a leader then points back to the object.
            let h = 2.0 * ctx.k;
            let (cx, top) = ((min[0] + max[0]) / 2.0 * f, max[1] * f);
            let half = 0.31 * h * label.chars().count() as f64;
            let first_y = top + 2.5 * h;
            let mut y = first_y;
            while placed.iter().any(|b: &[f64; 4]| cx - half < b[2] && b[0] < cx + half && y - 0.7 * h < b[3] && b[1] < y + 0.7 * h) {
                y += 1.5 * h;
            }
            placed.push([cx - half, y - 0.7 * h, cx + half, y + 0.7 * h]);
            if y > first_y {
                out.put(&text, crate::emit::polylines(&[(vec![[cx, y - 0.7 * h], [cx, top + 0.5 * h]], false)], &text.name, 1.0, None));
            }
            out.put(&text, [ctx.text([cx, y], &label, 2.0, 0.0, &text, None)]);
        }
    }
    let key = overlay_key();
    let label = tr("Vergelijking", "Comparison");
    let (_, drawn) = rerun::replace(label, Some(&key), rerun::drawn(&key), || if out.is_empty() { Ok(Vec::new()) } else { out.write_handles(label) })?;
    Ok(drawn.len())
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

/// The comparison for the command line.
pub fn message(o: &Outcome) -> String {
    let r = &o.report;
    let mut lines = vec![format!("{} {} {} {}.", tr("Wat er in", "What is different in"), r.after.name, tr("anders is dan in", "from"), r.before.name)];
    lines.extend(r.summary());
    if r.unrelated {
        return lines.join("\n");
    }
    let listed: Vec<_> = r.listed().collect();
    let mut group = None;
    for row in listed.iter().take(LISTED) {
        if group != Some(&row.group) {
            lines.push(format!("— {} —", row.group));
            group = Some(&row.group);
        }
        lines.push(format!("  {} {} {}{}", row.change.label(), compare::kind_label(&row.kind), row.name, words(row)));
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
        lines.push(format!("{} {} {}", tr("Overlay:", "Overlay:"), o.overlay, tr("elementen op de lagen OI-VERGELIJKING-* (wissen: CIV_COMPARE WISSEN=ja)", "entities on the layers OI-COMPARE-* (clear: CIV_COMPARE WISSEN=ja)")));
    }
    lines.join("\n")
}

/// A row's words: its own changes, then what followed.
pub fn words(row: &compare::Row) -> String {
    let own: Vec<&str> = row.words.iter().filter(|w| !w.followed).map(|w| w.text.as_str()).collect();
    let followed: Vec<&str> = row.words.iter().filter(|w| w.followed).map(|w| w.text.as_str()).collect();
    let mut s = String::new();
    if !own.is_empty() {
        s = format!(": {}", own.join("; "));
    }
    if !followed.is_empty() {
        s.push_str(&format!("{}{} {}", if s.is_empty() { ": " } else { "; " }, tr("gevolgd:", "followed:"), followed.join("; ")));
    }
    s
}

/// The comparison in the command's JSON result.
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
