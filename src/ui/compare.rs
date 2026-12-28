use eframe::egui::{self, Color32, RichText};

use super::app::{badge, button_bar, group, job_status, list_frame, page_header, primary_button, ACCENT, ERR_RED, OK_GREEN, WARN};
use super::browse::Browse;
use super::jobs::{poll, Job};
use crate::bridge;
use crate::civiel::compare::{self as run, Outcome};
use crate::compare::{Change, Role, Row};
use crate::lang::tr;
use crate::project;

const ROWS_PER_CHANGE: usize = 200;

pub struct ComparePage {
    path: String,
    browse: Browse,
    draw: bool,
    job: Option<Job<Outcome>>,
    clearing: Option<Job<usize>>,
    outcome: Option<Outcome>,
    message: Option<(bool, String)>,
}

impl Default for ComparePage {
    fn default() -> Self {
        Self { path: String::new(), browse: Browse::default(), draw: true, job: None, clearing: None, outcome: None, message: None }
    }
}

fn colour(c: Change) -> Color32 {
    match c {
        Change::New => OK_GREEN,
        Change::Changed => Color32::from_rgb(240, 140, 40),
        Change::Followed => WARN,
        Change::Removed => ERR_RED,
        Change::Unchanged => Color32::from_gray(150),
    }
}

impl ComparePage {
    pub fn start_with(&mut self, path: std::path::PathBuf, draw: bool) {
        self.path = path.to_string_lossy().into_owned();
        self.draw = draw;
        self.start();
    }

    fn start(&mut self) {
        if self.job.is_some() {
            return;
        }
        let path = std::path::PathBuf::from(self.path.trim());
        let draw = self.draw;
        self.message = None;
        self.job = Some(Job::spawn(tr("Vergelijken…", "Comparing…"), move |progress| {
            let opt = crate::civiel::settings();
            bridge::as_one_step(tr("Vergelijking", "Comparison"), || run::run(&opt, &path, draw, progress))
        }));
    }

    fn finish(&mut self) {
        if let Some(r) = poll(&mut self.job) {
            match r {
                Ok(o) => {
                    let n = o.report.differing().count();
                    self.message = Some((true, format!("{} {} ({} s)", n, tr("verschillen", "differences"), crate::compare::num(o.seconds, 1))));
                    self.outcome = Some(o);
                }
                Err(e) => self.message = Some((false, e)),
            }
        }
        if let Some(r) = poll(&mut self.clearing) {
            if r.is_ok() {
                if let Some(o) = &mut self.outcome {
                    o.overlay = 0;
                    o.drawn.clear();
                }
            }
            self.message = Some(match r {
                Ok(n) => (true, format!("{} {n} {}", tr("Overlay gewist:", "Overlay cleared:"), tr("elementen", "entities"))),
                Err(e) => (false, e),
            });
        }
    }

    pub fn page(&mut self, ui: &mut egui::Ui) {
        self.finish();
        page_header(
            ui,
            "compare",
            tr("Vergelijken met een andere versie", "Compare with another version"),
            tr(
                "Wat er in een andere versie (een tekening of een teruggekomen GWSW-bestand) anders is dan in deze tekening, per object. De tekening zelf verandert niet.",
                "What is different in another version (a drawing or a GWSW file that came back) from this drawing, per object. The drawing itself does not change.",
            ),
        );
        group(ui, tr("Andere versie", "Other version"), |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.path).hint_text(tr("pad naar de andere versie", "path to the other version")).desired_width(420.0));
                self.browse.button(ui, &mut self.path, tr("Andere versie kiezen", "Choose the other version"), &format!("{}, GWSW", project::names()), &[project::extensions(), vec!["ttl"]].concat());
            });
            ui.checkbox(&mut self.draw, tr("Verschillen in de tekening tonen (overlay op OI-VERGELIJKING-lagen)", "Show the differences in the drawing (overlay on OI-COMPARE layers)"));
        });
        if let Some((ok, m)) = &self.message {
            ui.colored_label(if *ok { OK_GREEN } else { ERR_RED }, m);
        }
        let Some(o) = &self.outcome else {
            group(ui, tr("Resultaat", "Result"), |ui| {
                job_status(ui, &self.job);
                if self.job.is_none() {
                    ui.label(RichText::new(tr("Kies de andere versie en klik op Vergelijken.", "Choose the other version and click Compare.")).weak());
                }
            });
            return;
        };
        let r = &o.report;
        let title = format!("{} {} {} {}", tr("Wat er in", "What is different in"), r.after.name, tr("anders is dan in", "from"), r.before.name);
        group(ui, &title, |ui| {
            if r.unrelated {
                ui.colored_label(WARN, r.summary().join(" "));
                return;
            }
            ui.horizontal_wrapped(|ui| {
                for c in [Change::New, Change::Changed, Change::Followed, Change::Removed, Change::Unchanged] {
                    badge(ui, &format!("{} {}", r.count(Role::Design, c) + r.count(Role::Plain, c), c.label()), colour(c));
                }
            });
            for line in [Role::Design, Role::Derived, Role::Plain].into_iter().filter_map(|role| r.count_line(role)).chain(r.outside_line()) {
                ui.label(RichText::new(line).small());
            }
            if o.overlay > 0 {
                ui.label(RichText::new(run::overlay_stays()).small());
                if let Some(missing) = run::not_drawn(o) {
                    ui.colored_label(WARN, missing);
                }
                ui.label(RichText::new(run::colour_key(o)).small());
            }
        });
        if r.unrelated {
            return;
        }
        let listed: Vec<&Row> = r.differing().collect();
        let mut clicked: Option<&Row> = None;
        group(ui, tr("Wat er verschilt", "What differs"), |ui| {
            if listed.is_empty() {
                ui.label(RichText::new(tr("Er is geen verschil.", "There is no difference.")).weak());
                return;
            }
            list_frame(ui, 420.0, "compare-rows", |ui| {
                for change in [Change::New, Change::Changed, Change::Followed, Change::Removed] {
                    let rows: Vec<&&Row> = listed.iter().filter(|row| row.change == change).collect();
                    if rows.is_empty() {
                        continue;
                    }
                    egui::CollapsingHeader::new(RichText::new(format!("{} ({})", change.label(), rows.len())).strong().color(colour(change))).id_salt(change.key()).default_open(true).show(ui, |ui| {
                        let mut group = None;
                        for row in rows.iter().take(ROWS_PER_CHANGE) {
                            if group != Some(&row.group) {
                                ui.label(RichText::new(&row.group).small().strong().color(ACCENT));
                                group = Some(&row.group);
                            }
                            ui.horizontal_wrapped(|ui| {
                                if ui.add(egui::Button::new(RichText::new(row.called()).strong()).small()).on_hover_text(tr("Selecteren en inzoomen", "Select and zoom")).clicked() {
                                    clicked = Some(row);
                                }
                                for w in &row.words {
                                    word(ui, &w.text, w.followed);
                                }
                            });
                        }
                        if rows.len() > ROWS_PER_CHANGE {
                            ui.label(RichText::new(format!("… {} {}", rows.len() - ROWS_PER_CHANGE, tr("meer in de CSV", "more in the CSV"))).small().weak());
                        }
                    });
                }
            });
            ui.label(RichText::new(tr("Cursief: meegewijzigd (hoogtes en lengtes die uit een ander object volgen, een vorm die een ander object volgt).", "Italic: followed (computed levels and lengths, a shape that follows another object).")).small().weak());
        });
        group(ui, tr("Hoe er vergeleken is", "How it was compared"), |ui| {
            ui.label(RichText::new(r.plain_text()).small().weak());
            ui.label(RichText::new(r.tolerance_text()).small().weak());
            if let Some(p) = &o.csv {
                ui.label(RichText::new(format!("CSV: {}", p.display())).small().weak());
            }
        });
        if let Some(row) = clicked {
            let drawn = r.rows.iter().position(|x| std::ptr::eq(x, row)).and_then(|i| o.drawn.get(&i)).cloned().unwrap_or_default();
            zoom_to(r, row, &drawn, o.f);
        }
    }

    pub fn actions(&mut self, ui: &mut egui::Ui) {
        button_bar(ui, |ui| {
            let ready = !self.path.trim().is_empty() && self.job.is_none() && self.clearing.is_none();
            if ui.add_enabled(ready, primary_button(tr("Vergelijken", "Compare"))).clicked() {
                self.start();
            }
            if ui.add_enabled(self.clearing.is_none() && self.job.is_none(), egui::Button::new(tr("Overlay wissen", "Clear overlay"))).clicked() {
                self.clearing = Some(Job::spawn(tr("Overlay wissen…", "Clearing the overlay…"), |_| bridge::as_one_step(tr("Vergelijking wissen", "Clear comparison"), run::clear)));
            }
            job_status(ui, &self.job);
            job_status(ui, &self.clearing);
        });
    }
}

fn word(ui: &mut egui::Ui, text: &str, followed: bool) {
    use egui::text::{LayoutJob, TextFormat};
    let size = ui.style().text_styles.get(&egui::TextStyle::Small).map(|f| f.size).unwrap_or(10.0) + 1.0;
    let color = if followed { Color32::from_gray(150) } else { ui.visuals().strong_text_color() };
    let format = |font: egui::FontId| TextFormat { font_id: font, color, italics: followed, ..Default::default() };
    let mut job = LayoutJob::default();
    for (i, part) in text.split('→').enumerate() {
        if i > 0 {
            job.append("→", 0.0, format(egui::FontId::monospace(size)));
        }
        job.append(part, 0.0, format(egui::FontId::proportional(size)));
    }
    ui.label(job);
}

fn zoom_to(r: &crate::compare::Report, row: &Row, drawn: &[ocs_plugin_api::host::codec::Handle], f: f64) {
    let own = r.before_state(row).map(|s| s.handles.clone()).unwrap_or_default();
    let handles = if own.is_empty() { drawn.to_vec() } else { own };
    let extents: Vec<([f64; 2], [f64; 2])> = [r.before_state(row), r.after_state(row)].into_iter().flatten().filter_map(|s| s.extent()).collect();
    let window = extents.split_first().map(|(first, rest)| {
        let (mut min, mut max) = *first;
        for (a, b) in rest {
            min = [min[0].min(a[0]), min[1].min(a[1])];
            max = [max[0].max(b[0]), max[1].max(b[1])];
        }
        let pad = ((max[0] - min[0]).max(max[1] - min[1]) * 0.5).max(5.0);
        ([(min[0] - pad) * f, (min[1] - pad) * f], [(max[0] + pad) * f, (max[1] + pad) * f])
    });
    bridge::spawn_command(move || {
        if let Some((min, max)) = window {
            if let Err(e) = bridge::zoom_window(min, max) {
                bridge::error(&e);
            }
        }
        let _ = bridge::select(&handles);
    });
}
