//! Workbench page: a local GIS file (GeoJSON, Shapefile, GeoPackage,
//! KML/KMZ, GPX, CSV) into the drawing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Color32, RichText, Vec2};

use super::browse::Browse;
use super::jobs::{poll, Job};
use crate::bestand::{self, FileOptions};
use crate::bridge;
use crate::geoimport::{self, Export};
use crate::gis::files::{self, FileData};
use crate::lang::tr;
use crate::survey::{self, Description};

const ACCENT: Color32 = Color32::from_rgb(33, 150, 220);

/// The CRS an export is read in: the project's.
fn project_crs() -> String {
    bridge::site().map(|s| s.crs).unwrap_or_else(|| "EPSG:4326".into())
}

/// What the reading found: the GIS features, and the drawing when the
/// file is an Open Infra export.
struct Read {
    data: FileData,
    bounds: Option<[f64; 4]>,
    fields: Vec<String>,
    restore: Restore,
}

/// The file as an Open Infra export, read in one project CRS.
struct Restore {
    export: Option<Export>,
    /// Why the file cannot be put back as a drawing, when it could not.
    unrestorable: Option<String>,
    /// The project CRS the export was read in (and its restore checked for).
    crs: String,
}

impl Restore {
    /// Not recognisable as an export: still a plain GIS file. Say why an
    /// export cannot be restored (its survey points, say).
    fn check(path: &Path, crs: String) -> Restore {
        match geoimport::read(path, &crs) {
            Ok(export) => Restore { export, unrestorable: None, crs },
            Err(e) => Restore { export: None, unrestorable: Some(e), crs },
        }
    }
}

type SurveyCheck = (Description, Result<survey::Plan, String>);

#[derive(Default)]
pub struct FilesPage {
    pub path: String,
    browse: Browse,
    /// The survey description chosen for this file, and its check.
    selected: Option<Description>,
    survey: Option<Result<survey::Plan, String>>,
    inspecting: Option<Job<SurveyCheck>>,
    /// The descriptions that fit the file in the source CRS of `checked_crs`.
    fitting: Option<Result<Vec<Description>, String>>,
    checked_crs: Option<String>,
    survey_browse: Browse,
    crs_edited: bool,
    crs_typing: bool,
    gpkg_layer: Option<String>,
    data: Option<Arc<FileData>>,
    bounds: Option<[f64; 4]>,
    fields: Vec<String>,
    export: Option<Export>,
    /// The project CRS the export, or the refusal to restore it, holds
    /// for; `None` for a file that is no export.
    restore_crs: Option<String>,
    /// The restore checked again in a changed project CRS.
    recheck: Option<Job<Restore>>,
    /// Put an Open Infra export back as a drawing (else a plain GIS import).
    restore: bool,
    /// The read under way is the same file again (another GeoPackage
    /// table): it keeps the mode the user chose.
    keep_mode: bool,
    opt: Option<FileOptions>,
    read: Option<Job<Read>>,
    run: Option<Job<String>>,
    message: Option<(bool, String)>,
    /// The file (and GeoPackage layer) the preview was read from. An import
    /// uses this one, whatever the path field says by then.
    loaded: Option<(PathBuf, Option<String>)>,
    /// The source system to read the file in after a failed read, when its
    /// own `srsName` is wrong or missing.
    source: String,
}

impl FilesPage {
    /// Load `path` (from the ribbon's file dialog).
    pub fn open(&mut self, path: PathBuf) {
        self.path = path.to_string_lossy().into_owned();
        self.gpkg_layer = None;
        self.load(false);
    }

    /// Read the file; `keep_mode` for the same file again, else a new file
    /// opens in the recommended mode. A table chosen in the file read last
    /// is not asked of another path.
    fn load(&mut self, keep_mode: bool) {
        self.keep_mode = keep_mode;
        let path = PathBuf::from(self.path.trim().trim_matches('"'));
        if self.loaded.as_ref().is_none_or(|(p, _)| *p != path) {
            self.gpkg_layer = None;
        }
        self.read_as(None);
    }

    /// Read the file in the path field: in `chosen` when given, else in its
    /// own system or, when it declares none, the project's.
    fn read_as(&mut self, chosen: Option<String>) {
        let (p, layer) = (PathBuf::from(self.path.trim().trim_matches('"')), self.gpkg_layer.clone());
        let crs = project_crs();
        self.data = None;
        self.selected = None;
        self.survey = None;
        self.inspecting = None;
        self.fitting = None;
        self.checked_crs = None;
        self.survey_browse = Browse::default();
        self.crs_edited = false;
        self.export = None;
        self.restore_crs = None;
        self.recheck = None;
        self.opt = None;
        self.message = None;
        self.loaded = Some((p.clone(), layer.clone()));
        let fallback = bridge::site().unwrap_or_default().crs;
        self.read = Some(Job::spawn(tr("Bestand lezen…", "Reading the file…"), move |_| {
            let data = files::read_in(&p, layer.as_deref(), files::Source { chosen: chosen.as_deref(), fallback: Some(&fallback) })?;
            let restore = Restore::check(&p, crs);
            Ok(Read { bounds: data.bounds(), fields: data.fields(), data, restore })
        }));
    }

    /// Survey interpretation is opt-in and belongs only to the file just
    /// read. Only descriptions that fit the file are offered. A failed check
    /// keeps import disabled until corrected; the check runs again when the
    /// designer changes the source CRS.
    fn survey_choice(&mut self, ui: &mut egui::Ui, data: &Arc<FileData>, chosen: Option<String>) {
        if !data.features.first().is_some_and(|f| f.point_geometry) {
            return;
        }
        if let Some(result) = poll(&mut self.inspecting) {
            match result {
                Ok((description, outcome)) => {
                    self.selected = Some(description);
                    self.survey = Some(outcome);
                }
                Err(e) => {
                    self.selected = None;
                    self.survey = Some(Err(e));
                }
            }
        }
        let path = self.loaded.as_ref().map(|(p, _)| p.clone()).unwrap_or_default();
        let check = |description: Description, chosen: Option<String>| {
            let (data, path) = (data.clone(), path.clone());
            Job::spawn(tr("Meetpunten controleren…", "Checking survey points…"), move |_| {
                let site = bridge::site().ok_or_else(|| tr("Kies eerst een projectlocatie.", "Choose a project location first.").to_owned())?;
                let outcome = description.check(&site, &path, &data, chosen.as_deref());
                Ok((description, outcome))
            })
        };
        // Check the source CRS the designer settled on, not each keystroke.
        if self.checked_crs != chosen && !self.crs_typing {
            self.checked_crs = chosen.clone();
            self.fitting = None;
            if let Some(description) = self.selected.clone() {
                self.inspecting = Some(check(description, chosen.clone()));
                self.survey = None;
            }
        }
        let settled = self.checked_crs.clone();
        let fitting = self.fitting.get_or_insert_with(|| match survey::catalogue() {
            Ok(catalogue) => Ok(catalogue.iter().filter(|d| d.fits(data, settled.as_deref()).is_ok()).cloned().collect()),
            Err(e) => Err(e),
        }).clone();
        let plain = tr("GIS-objecten", "GIS features");
        let label = match (&self.selected, &self.survey) {
            _ if self.inspecting.is_some() => tr("Meetpunten controleren…", "Checking survey points…"),
            (Some(s), _) => s.name.as_str(),
            (None, Some(Err(_))) => tr("Ongeldige beschrijving", "Invalid description"),
            (None, _) => plain,
        }.to_owned();
        ui.label(RichText::new(tr("Importeren als", "Import as")).weak());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("survey-source").width(300.0).selected_text(label).show_ui(ui, |ui| {
                if ui.selectable_label(self.selected.is_none() && self.survey.is_none() && self.inspecting.is_none(), plain).clicked() {
                    self.selected = None;
                    self.survey = None;
                    self.inspecting = None;
                    self.message = None;
                }
                ui.separator();
                ui.weak(tr("Meetpunten voor Civiel", "Survey points for Civiel"));
                match &fitting {
                    Ok(choices) if choices.is_empty() => {
                        ui.weak(tr("Geen beschrijving past bij dit bestand. Kies een eigen beschrijving.",
                            "No description fits this file. Choose a custom description."));
                    }
                    Ok(choices) => for source in choices {
                        if ui.selectable_label(self.selected.as_ref() == Some(source), &source.name).on_hover_text(source.summary()).clicked() {
                            self.inspecting = Some(check(source.clone(), settled.clone()));
                            self.survey = None;
                            self.message = None;
                        }
                    },
                    Err(e) => { ui.colored_label(Color32::LIGHT_RED, e); }
                }
            });
            ui.label(tr("Eigen beschrijving", "Custom description"));
            if let Some(file) = self.survey_browse.button(ui, &mut String::new(),
                tr("Meetpuntbeschrijving openen", "Open survey description"), "JSON", &["json"])
            {
                let (data, path, chosen) = (data.clone(), path.clone(), settled.clone());
                self.inspecting = Some(Job::spawn(tr("Meetpunten controleren…", "Checking survey points…"), move |_| {
                    let description = Description::load(&file.to_string_lossy())?;
                    let site = bridge::site().ok_or_else(|| tr("Kies eerst een projectlocatie.", "Choose a project location first.").to_owned())?;
                    let outcome = description.check(&site, &path, &data, chosen.as_deref());
                    Ok((description, outcome))
                }));
                self.selected = None;
                self.survey = None;
                self.message = None;
            }
        });
        ui.end_row();
        if let Some(outcome) = &self.survey {
            ui.label(RichText::new(tr("Meetpunten", "Survey points")).weak());
            ui.vertical(|ui| {
                match outcome {
                    Ok(plan) => {
                        ui.strong(plan.heights.summary(plan.count()));
                        ui.label(format!("{} {} → {}", tr("Ligging", "Position"), plan.source_crs, plan.project_crs));
                    }
                    Err(e) => { ui.colored_label(Color32::LIGHT_RED, e); }
                }
                if let Some(s) = &self.selected {
                    ui.label(s.summary());
                    ui.weak(&s.attribution);
                }
            });
            ui.end_row();
        }
    }

    /// The export, or the refusal to restore it, of the file read; the
    /// mode chosen stays with `keep_mode`, else it is the recommended one.
    fn take_restore(&mut self, r: Restore, keep_mode: bool) {
        let Some(d) = &self.data else { return };
        let mut report = d.report(format!("{}: {} {}", d.format, d.features.len(), tr("objecten gelezen", "features read")));
        if let Some(e) = &r.unrestorable {
            report.push_str(&format!("\n{} {e}", tr("Niet terug te zetten als tekening:", "Cannot be restored as a drawing:")));
        }
        self.message = Some((true, report));
        self.restore_crs = (r.export.is_some() || r.unrestorable.is_some()).then_some(r.crs);
        if !keep_mode {
            self.restore = r.export.is_some();
        }
        if r.export.is_some() {
            // A survey description is offered only for a file that cannot
            // be put back (see `survey_choice`).
            self.selected = None;
            self.survey = None;
            self.inspecting = None;
        }
        self.export = r.export;
    }

    pub fn page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.read) {
            match r {
                Ok(Read { data: d, bounds, fields, restore }) => {
                    let site = bridge::site().unwrap_or_default();
                    let path = self.loaded.as_ref().map(|(p, _)| p.clone()).unwrap_or_default();
                    self.opt = Some(FileOptions::for_file(&path, &d, &site));
                    self.data = Some(Arc::new(d));
                    self.fields = fields;
                    self.bounds = bounds;
                    self.take_restore(restore, self.keep_mode);
                }
                Err(e) => self.message = Some((false, e)),
            }
        }
        // An export was read, and its restore checked, in the project CRS of
        // that moment. When that has changed since, its restore is checked
        // again before anything is imported: a refusal may no longer hold, a
        // restore may no longer be possible. The file read, and what was
        // chosen for it (the plain GIS import's settings, the source system
        // it was read in), stay; the mode chosen for an export stays, a
        // refused one opens in the recommended mode.
        if let Some(r) = poll(&mut self.recheck) {
            let r = r.unwrap_or_else(|e| Restore { export: None, unrestorable: Some(e), crs: project_crs() });
            self.take_restore(r, self.export.is_some());
        }
        if self.read.is_none() && self.run.is_none() && self.recheck.is_none() && self.restore_crs.as_ref().is_some_and(|c| *c != project_crs()) {
            if let Some((path, _)) = self.loaded.clone() {
                let crs = project_crs();
                self.recheck = Some(Job::spawn(tr("Export opnieuw controleren…", "Checking the export again…"), move |_| Ok(Restore::check(&path, crs))));
            }
        }
        if let Some(r) = poll(&mut self.run) {
            self.message = Some(match r {
                Ok(m) => {
                    bridge::info(&m);
                    (true, m)
                }
                Err(e) => (false, e),
            });
        }

        ui.add_space(4.0);
        ui.label(RichText::new(tr("GIS-bestand importeren", "Import a GIS file")).size(18.0).strong());
        ui.label(RichText::new(tr("GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX of CSV met coördinaatkolommen. Attributen komen als objectgegevens (XDATA) op de elementen.", "GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX or CSV with coordinate columns. Attributes become object data (XDATA) on the entities.")).weak());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(tr("Bestand", "File"));
            let r = ui.add(egui::TextEdit::singleline(&mut self.path).hint_text(tr("pad naar het bestand", "path to the file")).desired_width(ui.available_width() - 180.0));
            let picked = self.browse.button(ui, &mut self.path, tr("GIS-bestand openen", "Open a GIS file"), "GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX, GML, CSV", files::EXTENSIONS).is_some();
            if picked || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button(tr("Lezen", "Read")).clicked() {
                if picked {
                    self.gpkg_layer = None;
                }
                self.load(false);
            }
        });
        if let Some(status) = self.read.as_ref().map(Job::status).or_else(|| self.recheck.as_ref().map(Job::status)) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(status);
            });
        }
        let Some(data) = self.data.clone() else {
            if self.read.is_none() && matches!(self.message, Some((false, _))) && self.loaded.is_some() {
                // A wrong or missing srsName can leave nothing to draw: read
                // the file again in the system it really uses.
                ui.add_space(6.0);
                let mut again = false;
                ui.horizontal(|ui| {
                    ui.label(tr("Bronstelsel", "Source system"));
                    ui.add(egui::TextEdit::singleline(&mut self.source).hint_text("EPSG:28992").desired_width(140.0));
                    again = ui.add_enabled(!self.source.trim().is_empty(), egui::Button::new(tr("Opnieuw lezen in dit stelsel", "Read again in this system"))).clicked();
                });
                if again {
                    self.keep_mode = false;
                    self.read_as(Some(self.source.trim().to_string()));
                }
            }
            self.status(ui);
            return;
        };
        let Some(mut opt) = self.opt.take() else { return };
        if let Some(x) = &self.export {
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new(tr("Open Infra-export herkend", "Open Infra export recognised")).strong().color(ACCENT));
                let tables = if x.tables.is_empty() { String::new() } else { format!(" ({})", x.tables.join(", ")) };
                ui.label(format!(
                    "{} {}{tables}, {} {}{}.",
                    x.features.len(),
                    tr("elementen", "elements"),
                    x.layer_names().len(),
                    tr("lagen", "layers"),
                    if x.version == 0 { tr(", gemaakt vóór de exportmarkering", ", made before the export marker") } else { "" }
                ));
                ui.radio_value(&mut self.restore, true, tr("Tekening terugzetten (aanbevolen)", "Restore the drawing (recommended)"));
                ui.label(RichText::new(tr(
                    "Elk element op zijn eigen laag met de laagstijl (kleur, lijntype, lijndikte; NLCS), teksten als tekst met hun hoogte en hoek, cirkels, bogen, gesloten vormen en symbolen terug, en de objectgegevens zonder de exportvelden.",
                    "Each element on its own layer with the layer style (colour, linetype, lineweight; NLCS), texts as text with their height and angle, circles, arcs, closed shapes and symbols back, and the object data without the export fields.",
                )).small().weak());
                ui.radio_value(&mut self.restore, false, tr("Gewone GIS-import", "Plain GIS import"));
            });
        }
        let restore = self.restore && self.export.is_some();
        let mut reload = None;
        ui.add_space(6.0);
        if !restore {
            egui::Grid::new("files-opt").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new(tr("Formaat", "Format")).weak());
                ui.label(format!("{} · {} {}", data.format, data.features.len(), tr("objecten", "features")));
                ui.end_row();
                if let Some(b) = self.bounds {
                    ui.label(RichText::new(tr("Bereik", "Extent")).weak());
                    ui.label(RichText::new(format!("{:.2}, {:.2} — {:.2}, {:.2}", b[0], b[1], b[2], b[3])).monospace());
                    ui.end_row();
                }
                if data.layers.len() > 1 {
                    ui.label(RichText::new(tr("GeoPackage-laag", "GeoPackage layer")).weak());
                    let mut pick = None;
                    let all = format!("{} ({})", tr("Alle lagen", "All layers"), data.layers.len());
                    egui::ComboBox::from_id_salt("gpkg-layer").selected_text(self.gpkg_layer.clone().unwrap_or_else(|| all.clone())).show_ui(ui, |ui| {
                        if ui.selectable_label(self.gpkg_layer.is_none(), &all).clicked() {
                            pick = Some(None);
                        }
                        for l in &data.layers {
                            if ui.selectable_label(self.gpkg_layer.as_deref() == Some(l.as_str()), l).clicked() {
                                pick = Some(Some(l.clone()));
                            }
                        }
                    });
                    if let Some(l) = pick.filter(|l| *l != self.gpkg_layer) {
                        reload = Some(l);
                    }
                    ui.end_row();
                }
                ui.label(RichText::new(tr("Coördinatenstelsel", "Coordinate system")).weak());
                ui.horizontal(|ui| {
                    let edit = ui.add(egui::TextEdit::singleline(&mut opt.crs).desired_width(140.0));
                    self.crs_edited |= edit.changed();
                    self.crs_typing = edit.has_focus();
                    if self.crs_edited {
                        ui.weak(tr("handmatig ingesteld", "entered manually"));
                    } else if data.format == "GeoJSON" && data.source_crs.is_some() {
                        ui.weak(tr("GeoJSON-standaard (WGS 84)", "GeoJSON default (WGS 84)"));
                    } else if data.crs.is_some() {
                        ui.weak(tr("uit het bestand", "from the file"));
                    } else {
                        ui.colored_label(Color32::from_rgb(229, 192, 123), tr("Controleer het bronstelsel.", "Check the source CRS."));
                    }
                });
                ui.end_row();
                if data.format == "GeoJSON" && self.export.is_none() {
                    self.survey_choice(ui, &data, self.crs_edited.then(|| opt.crs.trim().to_owned()));
                    if self.selected.is_some() || self.survey.is_some() || self.inspecting.is_some() {
                        return;
                    }
                }
                ui.label(RichText::new(tr("Laag", "Layer")).weak());
                // Drawn on as typed; a layer group cannot name a layer with a
                // space, so such a layer stays out of this file's group (#143).
                ui.horizontal(|ui| {
                    if ui.add(egui::TextEdit::singleline(&mut opt.layer).desired_width(260.0)).changed() {
                        opt.typed_layer = true;
                    }
                    if opt.layer.trim().contains(char::is_whitespace) {
                        ui.label(RichText::new(tr("buiten de laaggroep", "outside the layer group")).small().color(Color32::GRAY))
                            .on_hover_text(tr(
                                "Een laag met een spatie in de naam kan niet in de laaggroep van dit bestand. Laat de spatie weg (bijvoorbeeld Ontwerp_wegen) om de laag in de groep te krijgen.",
                                "A layer with a space in its name cannot be in this file's layer group. Leave out the space (for instance Ontwerp_wegen) to have the layer in the group.",
                            ));
                    }
                });
                ui.end_row();
                let field_combo = |ui: &mut egui::Ui, id: &str, value: &mut Option<String>| {
                    egui::ComboBox::from_id_salt(id).selected_text(value.clone().unwrap_or_else(|| "—".into())).show_ui(ui, |ui| {
                        ui.selectable_value(value, None, "—");
                        for f in &self.fields {
                            ui.selectable_value(value, Some(f.clone()), f);
                        }
                    });
                };
                ui.label(RichText::new(tr("Laag per waarde van", "One layer per value of")).weak());
                field_combo(ui, "split-by", &mut opt.split_by);
                ui.end_row();
                if self.gpkg_layer.is_none() && data.layers.len() > 1 {
                    ui.label("");
                    ui.checkbox(&mut opt.per_table, tr("Eén laag per GeoPackage-laag", "One layer per GeoPackage layer"));
                    ui.end_row();
                }
                ui.label(RichText::new(tr("Label", "Label")).weak());
                field_combo(ui, "label-by", &mut opt.label_field);
                ui.end_row();
                ui.label(RichText::new(tr("Teksthoogte (m)", "Text height (m)")).weak());
                ui.add(egui::DragValue::new(&mut opt.text_m).range(0.1..=50.0).speed(0.1));
                ui.end_row();
                ui.label(RichText::new(tr("Kleur (ACI)", "Colour (ACI)")).weak());
                ui.add(egui::DragValue::new(&mut opt.aci).range(1..=255));
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut opt.clip, tr("Bijsnijden tot het importgebied", "Clip to the import area"));
                ui.end_row();
            });
        }
        if let Some(l) = reload {
            self.gpkg_layer = l;
            self.opt = Some(opt);
            self.load(true);
            return;
        }
        ui.add_space(8.0);
        let can = self.run.is_none() && self.recheck.is_none() && self.inspecting.is_none() && bridge::site().is_some() && !matches!(&self.survey, Some(Err(_)));
        let action = if self.selected.is_some() || self.survey.is_some() { tr("Meetpunten importeren", "Import survey points") } else { tr("OK en importeren", "OK and import") };
        let b = egui::Button::new(RichText::new(action).strong().color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(150.0, 28.0));
        if ui.add_enabled(can, b).clicked() {
            let (site, d, o) = (bridge::site().unwrap_or_default(), data.clone(), opt.clone());
            // The file the preview came from, whatever the path field says by now.
            let (path, layer) = self.loaded.clone().unwrap_or_default();
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
            match self.export.clone().filter(|_| restore) {
                None if self.selected.is_some() || self.survey.is_some() => {
                    if let (Some(description), Some(Ok(_))) = (&self.selected, &self.survey) {
                        let description = description.clone();
                        let chosen = self.crs_edited.then(|| o.crs.trim().to_owned());
                        self.run = Some(Job::spawn(tr("Meetpunten importeren…", "Importing survey points…"), move |_| {
                            description.place_file(&site, &path, &d, chosen.as_deref())
                        }));
                    }
                }
                // Read in this project CRS: the page checks it again on a change.
                Some(x) => {
                    self.run = Some(Job::spawn(tr("Terugzetten…", "Restoring…"), move |p| {
                        bestand::place_export(&site, &x, &o.layer, o.text_m, &name, p)
                    }));
                }
                // The system may have been edited here: GML arcs are read in
                // it, from the file the preview came from.
                None => {
                    self.run = Some(Job::spawn(tr("Importeren…", "Importing…"), move |p| {
                        let reread = bestand::reread_in(&path, layer.as_deref(), &d, &o.crs)?;
                        bestand::place(&site, reread.as_ref().unwrap_or(&d), &o, &name, p)
                    }));
                }
            }
        }
        self.opt = Some(opt);
        if bridge::site().is_none() {
            ui.label(RichText::new(tr("Stel eerst de projectlocatie in.", "Set the project location first.")).color(Color32::from_rgb(229, 192, 123)));
        }
        if let Some(j) = &self.run {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(j.status());
            });
        }
        self.status(ui);
    }

    fn status(&self, ui: &mut egui::Ui) {
        if let Some((ok, m)) = &self.message {
            ui.label(RichText::new(m).color(if *ok { Color32::from_rgb(152, 195, 121) } else { Color32::from_rgb(224, 108, 117) }));
        }
        ui.add_space(4.0);
        ui.label(RichText::new(format!("{} GIS_FILE_IMPORT <path> [EPSG:code] [SURVEY=…]", tr("Commando:", "Command:"))).small().monospace().weak());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod import_drawing {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/import_drawing.rs"));
    }

    fn load_page(text: &str, extension: &str) -> FilesPage {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("oi-file-message-{}-{serial}.{extension}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        load_page_path(path)
    }

    fn load_page_path(path: PathBuf) -> FilesPage {
        let mut page = FilesPage::default();
        page.open(path.clone());
        wait(&mut page);
        std::fs::remove_file(path).unwrap();
        page
    }

    /// Draws the page once.
    fn draw(page: &mut FilesPage) {
        let ctx = egui::Context::default();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| page.page(ui));
        });
        // This headless test has no renderer. Explicitly consume its
        // texture updates before dropping the completed frame.
        frame.textures_delta.clear();
    }

    /// Draws the page until its read is done.
    fn wait(page: &mut FilesPage) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let busy = |page: &FilesPage| page.read.is_some() || page.recheck.is_some();
        while busy(page) && std::time::Instant::now() < deadline {
            draw(page);
            if busy(page) { std::thread::sleep(std::time::Duration::from_millis(2)); }
        }
        assert!(!busy(page), "bestandslezing niet binnen vijf seconden afgerond");
    }

    /// A marked export with two tables opens in restore mode; after the
    /// user chose the plain GIS import, picking one table keeps that mode.
    #[test]
    fn choosing_a_table_keeps_the_plain_gis_import() {
        use crate::geoexport::{self, GeoFeature, Geom};
        use std::collections::BTreeMap;
        let mut site = crate::gis::site::Site::default();
        site.crs = "EPSG:28992".into();
        let props = |kind: &str| BTreeMap::from([("laag".to_string(), "0".to_string()), ("cad_type".to_string(), kind.to_string()), ("cad_handle".to_string(), "1A".to_string())]);
        let feats = vec![
            GeoFeature { geom: Geom::Point([104885.0, 425330.0, 0.0]), props: props("punt") },
            GeoFeature { geom: Geom::Line(vec![[104885.0, 425330.0, 0.0], [104895.0, 425330.0, 0.0]]), props: props("lijn") },
        ];
        let path = std::env::temp_dir().join(format!("oi-gpkg-mode-{}.gpkg", std::process::id()));
        geoexport::geopackage(&feats, &site, &path, &geoexport::Styles::default()).unwrap();
        let mut page = FilesPage::default();
        page.open(path.clone());
        wait(&mut page);
        assert!(page.export.is_some() && page.restore, "a new export opens in restore mode");
        page.restore = false;
        page.gpkg_layer = Some("punten".into());
        page.load(true);
        wait(&mut page);
        std::fs::remove_file(path).unwrap();
        assert!(page.export.is_some());
        assert!(!page.restore, "the chosen plain GIS import stays");
        assert_eq!(page.data.as_ref().unwrap().features.len(), 1, "only the chosen table");
    }

    /// A table chosen in one GeoPackage is not asked of another file whose
    /// path is typed after it: that file opens with all its tables.
    #[test]
    fn another_path_starts_without_the_chosen_table() {
        use crate::geoexport::{self, GeoFeature, Geom};
        use std::collections::BTreeMap;
        let mut site = crate::gis::site::Site::default();
        site.crs = "EPSG:28992".into();
        let props = |kind: &str| BTreeMap::from([("laag".to_string(), "0".to_string()), ("cad_type".to_string(), kind.to_string()), ("cad_handle".to_string(), "1A".to_string())]);
        let point = GeoFeature { geom: Geom::Point([104885.0, 425330.0, 0.0]), props: props("punt") };
        let line = GeoFeature { geom: Geom::Line(vec![[104885.0, 425330.0, 0.0], [104895.0, 425330.0, 0.0]]), props: props("lijn") };
        let dir = std::env::temp_dir();
        let (first, second) = (dir.join(format!("oi-gpkg-a-{}.gpkg", std::process::id())), dir.join(format!("oi-gpkg-b-{}.gpkg", std::process::id())));
        geoexport::geopackage(&[point.clone(), line], &site, &first, &geoexport::Styles::default()).unwrap();
        geoexport::geopackage(&[point], &site, &second, &geoexport::Styles::default()).unwrap();
        let mut page = FilesPage::default();
        page.open(first.clone());
        wait(&mut page);
        page.gpkg_layer = Some("lijnen".into());
        page.load(true);
        wait(&mut page);
        assert_eq!(page.data.as_ref().unwrap().features.len(), 1, "the chosen table");
        // Typed: the other file, which has no table `lijnen`.
        page.path = second.to_string_lossy().into_owned();
        page.load(false);
        wait(&mut page);
        assert_eq!(page.gpkg_layer, None);
        assert!(page.data.is_some(), "{:?}", page.message);
        // The same file again keeps a chosen table.
        page.gpkg_layer = Some("punten".into());
        page.load(true);
        assert_eq!(page.gpkg_layer.as_deref(), Some("punten"));
        wait(&mut page);
        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(second);
        assert!(page.data.is_some(), "{:?}", page.message);
    }

    /// A survey export refused for the project CRS of the moment is checked
    /// again when the project CRS changes, before anything is imported: in
    /// the system it was measured in it is restored as survey points, not
    /// imported as plain GIS circles.
    #[test]
    fn a_refused_restore_is_checked_again_in_a_new_project_crs() {
        use crate::geoexport::{self, GeoFeature, Geom};
        use crate::gis::site::Site;
        use std::collections::BTreeMap;
        let utm = Site { crs: "EPSG:32631".into(), ..Site::default() };
        let props = BTreeMap::from([
            ("laag", "0"), ("cad_type", "punt"), ("cad_handle", "1A"), (crate::survey::KIND, "survey"),
            ("puntnummer", "P1"), ("x", "614468.949"), ("y", "5741666.226"),
        ].map(|(k, v)| (k.to_string(), v.to_string())));
        let point = GeoFeature { geom: Geom::Point([614468.949, 5741666.226, 0.3048]), props };
        let path = std::env::temp_dir().join(format!("oi-gpkg-refused-{}.gpkg", std::process::id()));
        geoexport::geopackage(&[point], &utm, &path, &geoexport::Styles::default()).unwrap();
        let mut page = FilesPage::default();
        // WGS 84 into RD: no verified transformation for survey points.
        bridge::with_workbench_document(None, Some(Site::default()), || {
            page.open(path.clone());
            wait(&mut page);
        });
        assert!(page.export.is_none() && page.message.as_ref().is_some_and(|(_, m)| m.contains("Amersfoort")), "{:?}", page.message);
        // A survey description tried on the refused file does not outlast it.
        page.selected = Some(survey::catalogue().unwrap()[0].clone());
        page.survey = Some(Err("past niet".into()));
        // The designer corrects the project location and returns to the file.
        bridge::with_workbench_document(None, Some(utm), || {
            draw(&mut page);
            wait(&mut page);
        });
        assert!(page.export.is_some() && page.restore, "{:?}", page.message);
        assert!(page.selected.is_none() && page.survey.is_none(), "a restore is not held back by a description");
        // The designer chooses the plain GIS import with a layer and clipping
        // of their own, then changes the project CRS once more: the restore
        // is checked again, the file and the settings for it stay.
        page.restore = false;
        let opt = page.opt.as_mut().unwrap();
        opt.layer = "Pier_eigen".into();
        opt.typed_layer = true;
        opt.clip = true;
        let data = page.data.clone().unwrap();
        bridge::with_workbench_document(None, Some(Site { crs: "EPSG:3857".into(), ..Site::default() }), || {
            draw(&mut page);
            wait(&mut page);
            draw(&mut page);
        });
        std::fs::remove_file(path).unwrap();
        assert!(page.export.is_some() && page.restore_crs.as_deref() == Some("EPSG:3857"), "{:?}", page.message);
        assert!(!page.restore, "the chosen plain GIS import stays");
        let opt = page.opt.as_ref().unwrap();
        assert_eq!((opt.layer.as_str(), opt.typed_layer, opt.clip), ("Pier_eigen", true, true));
        assert!(page.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)), "the file is not read again");
    }

    #[test]
    fn csv_file_page_reports_the_skipped_row_and_reason() {
        let page = load_page("x,y\n100,200\nbad,220\n", "csv");
        let data = page.data.as_ref().unwrap();
        assert_eq!((data.features.len(), data.skipped, data.warnings.len()), (1, 1, 1));
        assert_eq!(page.message, Some((true, format!("CSV: 1 {}\n{}", tr("objecten gelezen", "features read"), data.warnings.join("\n")))));
    }

    #[test]
    fn imro_file_page_reports_each_unreadable_object() {
        let text = include_str!("../../tests/fixtures/planning/synthetic-imro.gml")
            .replace("<imro:geometrie xlink:href=\"#polygon\"/>", "");
        let page = load_page(&text, "gml");
        let data = page.data.as_ref().unwrap();
        assert_eq!(data.features.len(), 2);
        assert!(data.warnings.iter().any(|w| w == &format!("zone: {}", tr("geen tekenbare geometrie", "no drawable geometry"))));
        assert!(data.warnings.iter().any(|w| w == &format!("maten: {}", tr("geen tekenbare geometrie", "no drawable geometry"))));
        assert_eq!(page.message, Some((true, format!("IMRO: 2 {}\n{}", tr("objecten gelezen", "features read"), data.warnings.join("\n")))));
    }

    #[test]
    fn clean_file_page_keeps_the_existing_message() {
        let page = load_page("x,y\n100,200\n", "csv");
        assert_eq!(page.message, Some((true, format!("CSV: 1 {}", tr("objecten gelezen", "features read")))));
    }

    #[test]
    fn gml_file_page_reports_the_broken_object_and_keeps_its_neighbour() {
        let page = load_page(include_str!("../../tests/fixtures/gml/mixed.gml"), "gml");
        let data = page.data.as_ref().unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
        assert_eq!((data.skipped, data.warnings.len()), (1, 1));
        assert!(data.warnings[0].contains("broken-line"));
        assert_eq!(page.message, Some((true, format!("GML: 1 {}\n{}", tr("objecten gelezen", "features read"), data.warnings[0]))));
    }

    /// An RD file with an arc by centre and radius, `srs` on its curve.
    fn rd_arc_file(srs: &str) -> String {
        format!(r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:t="urn:t"><wfs:member><t:rand gml:id="rand"><t:geometry><gml:Curve{srs}><gml:segments><gml:ArcByCenterPoint><gml:pos>155000 463000</gml:pos><gml:radius uom="m">5</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint></gml:segments></gml:Curve></t:geometry></t:rand></wfs:member></wfs:FeatureCollection>"#)
    }

    fn temp_gml(text: &str, name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("oi-arc-crs-{name}-{}.gml", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The dialog reads arcs again in the system it places the file from.
    #[test]
    fn gml_arcs_are_read_in_the_system_chosen_for_placement() {
        let unnamed = temp_gml(&rd_arc_file(""), "unnamed");
        let data = files::read(&unnamed, None).unwrap();
        assert_eq!((data.features.len(), data.skipped), (0, 1), "no system, no radius");
        let data = bestand::in_source_crs(&unnamed, None, data, "EPSG:28992").unwrap();
        assert!(data.warnings.is_empty(), "{:?}", data.warnings);
        assert!(data.features[0].lines[0].0.iter().all(|p| ((p[0] - 155000.0).hypot(p[1] - 463000.0) - 5.0).abs() < 1e-6));
        // A metre file corrected to degrees loses the radius it cannot place.
        let rd = temp_gml(&rd_arc_file(" srsName=\"EPSG:28992\""), "rd");
        let data = files::read(&rd, None).unwrap();
        assert_eq!(data.features[0].lines.len(), 1);
        let data = bestand::in_source_crs(&rd, None, data, "EPSG:4326").unwrap();
        assert_eq!((data.features.len(), data.skipped), (0, 1));
        // The same system needs no second read.
        let data = files::read(&rd, None).unwrap();
        std::fs::remove_file(&rd).unwrap();
        std::fs::remove_file(&unnamed).unwrap();
        assert_eq!(bestand::in_source_crs(&rd, None, data, "urn:ogc:def:crs:EPSG::28992").unwrap().features.len(), 1);
    }

    /// `GIS_FILE_IMPORT <path> [EPSG:28992]` draws the arcs of a file without
    /// a system.
    #[test]
    fn gml_command_override_draws_arcs_of_a_file_without_a_system() {
        let path = temp_gml(&rd_arc_file(""), "command");
        // With the system given, and without: then the project's (RD) applies.
        for crs in [Some("EPSG:28992"), None] {
            let drawing = std::sync::Arc::new(import_drawing::Drawing::default());
            let target = bridge::Target { sender: drawing.clone(), tab_id: 74119, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let site = crate::gis::site::Site::default();
            let result = bridge::with_command_context(target, Some(site.clone()), None, || bestand::import_path(&site, &path, crs, &|_| {}));
            let message = result.unwrap_or_else(|e| panic!("{crs:?}: {e}"));
            assert!(!drawing.entities.lock().unwrap().is_empty(), "{crs:?}: {message}");
            assert!(drawing.unexpected.lock().unwrap().is_empty());
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// An IMRO plan whose only object is a circle by centre point, in RD
    /// coordinates; `srs` is the `srsName` it declares, if any.
    fn imro_circle(srs: &str) -> String {
        format!(r#"<imro:FeatureCollectionIMRO xmlns:imro="http://www.geonovum.nl/imro/2012/1.1" xmlns:gml="http://www.opengis.net/gml/3.2"><gml:featureMember><imro:Bouwvlak gml:id="rond"><imro:geometrie><gml:Polygon{srs}><gml:exterior><gml:Ring><gml:curveMember><gml:Curve><gml:segments><gml:CircleByCenterPoint numArc="1"><gml:pos>155000 463000</gml:pos><gml:radius uom="m">5</gml:radius></gml:CircleByCenterPoint></gml:segments></gml:Curve></gml:curveMember></gml:Ring></gml:exterior></gml:Polygon></imro:geometrie></imro:Bouwvlak></gml:featureMember></imro:FeatureCollectionIMRO>"#)
    }

    /// RD wrongly declared as degrees leaves nothing to draw; the page still
    /// offers to read it again in the system it really uses.
    #[test]
    fn a_failed_read_can_be_repeated_in_another_source_system() {
        let path = temp_gml(&imro_circle(" srsName=\"EPSG:4326\""), "imro-degrees");
        let mut page = FilesPage::default();
        page.open(path.clone());
        wait(&mut page);
        assert!(page.data.is_none() && matches!(page.message, Some((false, _))), "{:?}", page.message);
        page.source = "EPSG:28992".into();
        page.read_as(Some(page.source.clone()));
        wait(&mut page);
        std::fs::remove_file(&path).unwrap();
        let data = page.data.as_ref().unwrap_or_else(|| panic!("{:?}", page.message));
        assert_eq!((data.format, data.features.len(), data.source_crs.as_deref()), ("IMRO", 1, Some("EPSG:28992")));
        assert_eq!(page.opt.as_ref().unwrap().crs, "EPSG:28992", "placed in the system it was read in");
    }

    /// The command reads the file in its system from the start, also when the
    /// file's own would leave nothing to draw, or when it names none.
    #[test]
    fn gml_command_reads_imro_in_the_given_system_at_once() {
        for (name, srs) in [("imro-wrong", " srsName=\"EPSG:4326\""), ("imro-none", "")] {
            let path = temp_gml(&imro_circle(srs), name);
            let drawing = std::sync::Arc::new(import_drawing::Drawing::default());
            let target = bridge::Target { sender: drawing.clone(), tab_id: 74120, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let site = crate::gis::site::Site::default();
            let result = bridge::with_command_context(target, Some(site.clone()), None, || bestand::import_path(&site, &path, Some("EPSG:28992"), &|_| {}));
            std::fs::remove_file(&path).unwrap();
            result.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!drawing.entities.lock().unwrap().is_empty(), "{name}");
        }
    }

    /// Changing the path field after a read does not change what is imported:
    /// a second read for an edited system opens the previewed file.
    #[test]
    fn an_import_uses_the_file_that_was_previewed() {
        let a = temp_gml(&rd_arc_file(""), "previewed");
        let b = temp_gml(&GML_POINT.replace("SRS", "EPSG:28992"), "edited");
        let mut page = FilesPage::default();
        page.open(a.clone());
        wait(&mut page);
        page.path = b.display().to_string();
        let data = page.data.take().map(Arc::unwrap_or_clone).unwrap();
        assert_eq!(data.source_crs.as_deref(), Some("EPSG:28992"), "no srsName: the project's system");
        let (path, layer) = page.loaded.clone().unwrap();
        assert_eq!(path, a);
        // Edited to another metre system: read again, from file A.
        let again = bestand::in_source_crs(&path, layer.as_deref(), data, "EPSG:2056").unwrap();
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        assert_eq!(again.source_crs.as_deref(), Some("EPSG:2056"));
        assert!(again.features[0].points.is_empty() && again.features[0].lines.len() == 1);
    }

    const GML_POINT: &str = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:t="urn:t"><wfs:member><t:p gml:id="p"><t:geometry><gml:Point srsName="SRS"><gml:pos>155000 463000</gml:pos></gml:Point></t:geometry></t:p></wfs:member></wfs:FeatureCollection>"#;

    #[test]
    fn gpkg_file_page_reports_the_broken_row_and_keeps_layer_choices() {
        let path = std::env::temp_dir().join(format!("oi-gpkg-message-{}.gpkg", std::process::id()));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(include_str!("../../tests/fixtures/geopackage/partial.sql")).unwrap();
        drop(db);
        let page = load_page_path(path);
        let data = page.data.as_ref().unwrap();
        // Both tables by default: two good rows of a_mix and the one of b_good.
        assert_eq!(data.features.len(), 3);
        assert_eq!(data.layers, vec!["a_mix", "b_good"]);
        assert_eq!((data.skipped, data.warnings.len()), (1, 1));
        assert!(data.warnings[0].contains("a_mix") && data.warnings[0].contains('2'));
        assert!(page.export.is_none(), "not an Open Infra export");
        assert!(page.opt.as_ref().unwrap().per_table);
        assert_eq!(page.message, Some((true, format!("GeoPackage: 3 {}\n{}", tr("objecten gelezen", "features read"), data.warnings[0]))));
    }

    // The language is cached once per app session. Each probe therefore runs
    // in its own process instead of changing the parallel test process.
    fn imro_language_probes(cases: &[&str]) {
        let mut failures = Vec::new();
        for case in cases {
            for language in ["nl", "en"] {
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "ui::files::tests::imro_message_probe_in_isolated_language", "--ignored", "--nocapture"])
                    .env("OPENAEC_TAAL", language)
                    .env("OIS_IMRO_MESSAGE_CASE", case)
                    .output().unwrap();
                if !output.status.success() {
                    failures.push(format!("{case}/{language}: {}\n{}\n{}", output.status, String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn sol_unusable_imro_page_and_command_keep_the_object_reason_in_both_languages() {
        imro_language_probes(&["page-unusable", "command-unusable"]);
    }

    #[test]
    fn imro_partial_import_uses_the_selected_language_and_one_line_per_warning() {
        imro_language_probes(&["page-partial", "command-partial"]);
    }

    #[test]
    #[ignore = "alleen via de procesproeven met een vaste taal"]
    fn imro_message_probe_in_isolated_language() {
        let language = std::env::var("OPENAEC_TAAL").unwrap();
        let dutch = language == "nl";
        assert_eq!(crate::lang::current(), if dutch { crate::lang::Lang::Nl } else { crate::lang::Lang::En });
        let case = std::env::var("OIS_IMRO_MESSAGE_CASE").unwrap();
        let partial = case.ends_with("partial");
        let text = if partial {
            include_str!("../../tests/fixtures/planning/partial-imro.gml")
        } else {
            include_str!("../../tests/fixtures/planning/unusable-imro.gml")
        };
        let reason = if dutch { "geen tekenbare geometrie" } else { "no drawable geometry" };
        let warnings = if partial { format!("zone: {reason}\nmaten: {reason}") } else { format!("zone: {reason}") };
        let drawing = std::sync::Arc::new(import_drawing::Drawing::default());
        let target = bridge::Target { sender: drawing.clone(), tab_id: 74118, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let site = crate::gis::site::Site::default();
        if case.starts_with("page-") {
            let page = bridge::with_command_context(target, Some(site), None, || load_page(text, "gml"));
            assert!(drawing.entities.lock().unwrap().is_empty());
            assert!(drawing.undo.lock().unwrap().is_empty());
            assert!(drawing.unexpected.lock().unwrap().is_empty());
            if partial {
                let data = page.data.as_ref().unwrap();
                assert_eq!(data.features.len(), 1);
                assert_eq!(data.warnings.len(), 2);
                let read = if dutch { "objecten gelezen" } else { "features read" };
                assert_eq!(page.message, Some((true, format!("IMRO: 1 {read}\n{warnings}"))));
            } else {
                assert!(page.data.is_none());
                assert!(page.opt.is_none());
                assert_eq!(page.message, Some((false, format!("Geen IMRO-planobjecten met geometrie gevonden\n{warnings}"))));
            }
        } else {
            assert!(case.starts_with("command-"));
            let path = std::env::temp_dir().join(format!("oi-imro-message-command-{}.gml", std::process::id()));
            std::fs::write(&path, text).unwrap();
            let result = bridge::with_command_context(target, Some(site.clone()), None, || {
                bestand::import_path(&site, &path, None, &|_| {})
            });
            std::fs::remove_file(path).unwrap();
            assert!(drawing.unexpected.lock().unwrap().is_empty());
            if partial {
                let n = drawing.entities.lock().unwrap().len();
                assert!(n > 0);
                assert_eq!(drawing.undo.lock().unwrap().len(), 1);
                let layers = drawing.layers.lock().unwrap().len();
                let summary = if dutch {
                    format!("IMRO: 1 objecten, {n} elementen op {layers} lagen. Kaartgegevens; controleer actuele regels en rechtsgeldigheid.")
                } else {
                    format!("IMRO: 1 features, {n} entities on {layers} layers. Map data; check current rules and legal validity.")
                };
                let message = result.unwrap();
                assert_eq!(message, format!("{summary}\n{warnings}"));
                assert_eq!(message.matches("zone:").count(), 1);
                assert_eq!(message.matches("maten:").count(), 1);
            } else {
                assert!(drawing.entities.lock().unwrap().is_empty());
                assert!(drawing.undo.lock().unwrap().is_empty());
                assert_eq!(result.unwrap_err(), format!("Geen IMRO-planobjecten met geometrie gevonden\n{warnings}"));
            }
        }
    }

}
