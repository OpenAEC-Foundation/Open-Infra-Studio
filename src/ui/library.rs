use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};

use crate::bridge;
use crate::lang::{self, tr, Lang};
use crate::library::draw::{self, View};
use crate::library::{self, place, Vehicle};

const ACCENT: Color32 = Color32::from_rgb(33, 150, 220);

pub struct LibraryPage {
    pub show_infra: bool,
    infra: super::infra::InfraPage,
    search: String,
    category: Option<&'static str>,
    region: Option<String>,
    selected: Option<String>,
    view: View,
    outcome: Outcome,
}

impl Default for LibraryPage {
    fn default() -> Self {
        Self { show_infra: false, infra: Default::default(), search: String::new(), category: None, region: None, selected: None, view: View::Top, outcome: Default::default() }
    }
}

fn matches(v: &Vehicle, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {} {} {} {}", v.id, v.name_en, v.name_nl, v.standard, v.region).to_lowercase();
    q.split_whitespace().all(|w| hay.contains(w))
}

#[derive(Clone, Default)]
pub(super) struct Outcome(Arc<Mutex<Option<Result<String, String>>>>);

impl Outcome {
    fn told(&self) -> MutexGuard<'_, Option<Result<String, String>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn run(&self, ui: &egui::Ui, what_to_do: &str, place: impl FnOnce() -> Result<(), String> + Send + 'static) {
        *self.told() = Some(Ok(what_to_do.into()));
        let (outcome, window) = (self.clone(), ui.ctx().clone());
        bridge::spawn_command(move || {
            if let Err(e) = place() {
                bridge::error(&e);
                *outcome.told() = Some(Err(e));
                window.request_repaint();
            }
        });
    }

    pub(super) fn show(&self, ui: &mut egui::Ui) {
        if let Some(told) = self.told().as_ref() {
            let (text, color) = match told {
                Ok(what_to_do) => (what_to_do, Color32::from_rgb(152, 195, 121)),
                Err(e) => (e, Color32::from_rgb(224, 108, 117)),
            };
            ui.label(RichText::new(crate::typed::keeping_its_spaces(text)).color(color));
        }
    }
}

fn draw_vehicle(ui: &mut egui::Ui, v: &Vehicle, view: View, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let shapes = draw::shapes(v, view);
    let b = draw::bounds(&shapes);
    let (w, h) = ((b[2] - b[0]).max(0.1), (b[3] - b[1]).max(0.1));
    let margin = 28.0;
    let scale = ((rect.width() - 2.0 * margin) as f64 / w).min((rect.height() - 2.0 * margin) as f64 / h);
    let cx = rect.center().x as f64 - (b[0] + b[2]) / 2.0 * scale;
    let cy = rect.center().y as f64 + (b[1] + b[3]) / 2.0 * scale;
    let to = |p: [f64; 2]| egui::pos2((cx + p[0] * scale) as f32, (cy - p[1] * scale) as f32);
    let stroke = Stroke::new(1.3, Color32::from_rgb(220, 228, 235));
    for s in &shapes {
        let pts: Vec<egui::Pos2> = draw::flatten(s).into_iter().map(to).collect();
        painter.add(egui::Shape::line(pts, stroke));
    }
    let o = to([0.0, 0.0]);
    painter.circle_stroke(o, 4.0, Stroke::new(1.5, ACCENT));
    painter.arrow(o, Vec2::new(22.0, 0.0), Stroke::new(1.5, ACCENT));
    let y = rect.bottom() - 10.0;
    let (x0, x1) = (to([b[0], 0.0]).x, to([b[2], 0.0]).x);
    painter.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0, ACCENT));
    painter.text(egui::pos2((x0 + x1) / 2.0, y - 2.0), egui::Align2::CENTER_BOTTOM, format!("{:.2} m", v.length()), egui::FontId::proportional(12.0), ACCENT);
}

impl LibraryPage {
    pub fn page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.show_infra, false, tr("Voertuigen", "Vehicles"));
            ui.selectable_value(&mut self.show_infra, true, tr("Infra-objecten", "Infrastructure"));
        });
        if self.show_infra { self.infra.page(ui); return; }
        ui.add_space(4.0);
        ui.label(RichText::new(tr("Voertuigbibliotheek", "Vehicle library")).size(18.0).strong());
        ui.label(
            RichText::new(tr(
                "Ontwerpvoertuigen uit AASHTO, FGSV, Austroads en de EU-maximummaten, plus gangbare voertuigen. Elk voertuig wordt een blok in boven- of zijaanzicht.",
                "Design vehicles from AASHTO, FGSV, Austroads and the EU maximum dimensions, plus common vehicles. Each vehicle becomes a block in plan or side view.",
            ))
            .weak(),
        );
        ui.add_space(6.0);

        let all = library::vehicles();
        let mut regions: Vec<String> = all.iter().map(|v| v.region.clone()).filter(|r| !r.is_empty()).collect();
        regions.sort();
        regions.dedup();

        ui.horizontal(|ui| {
            ui.label(tr("Zoeken", "Search"));
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(tr("bijv. bus, WB-62, Sattelzug", "e.g. bus, WB-62, Sattelzug")).desired_width(220.0));
            egui::ComboBox::from_id_salt("lib-cat")
                .selected_text(self.category.map(library::category_name).unwrap_or_else(|| tr("Alle categorieën", "All categories").into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.category, None, tr("Alle categorieën", "All categories"));
                    for (code, ..) in library::CATEGORIES {
                        if all.iter().any(|v| v.category == *code) {
                            ui.selectable_value(&mut self.category, Some(*code), library::category_name(code));
                        }
                    }
                });
            egui::ComboBox::from_id_salt("lib-region")
                .selected_text(self.region.clone().unwrap_or_else(|| tr("Alle regio's", "All regions").into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.region, None, tr("Alle regio's", "All regions"));
                    for r in &regions {
                        ui.selectable_value(&mut self.region, Some(r.clone()), r);
                    }
                });
        });
        ui.add_space(4.0);

        let q = self.search.to_lowercase();
        let list: Vec<&'static Vehicle> = all
            .iter()
            .filter(|v| self.category.is_none_or(|c| v.category == c))
            .filter(|v| self.region.as_ref().is_none_or(|r| &v.region == r))
            .filter(|v| matches(v, &q))
            .collect();
        if self.selected.as_ref().is_none_or(|id| !list.iter().any(|v| &v.id == id)) {
            self.selected = list.first().map(|v| v.id.clone());
        }

        let avail = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width((avail * 0.38).max(280.0));
                ui.label(RichText::new(format!("{} {}", list.len(), tr("voertuigen", "vehicles"))).small().weak());
                egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(egui::Margin::same(4)).corner_radius(3.0).show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("lib-list").max_height(560.0).auto_shrink([false, true]).show(ui, |ui| {
                        let mut cat = "";
                        for v in &list {
                            if v.category != cat {
                                cat = &v.category;
                                ui.add_space(4.0);
                                ui.label(RichText::new(library::category_name(cat).to_uppercase()).small().color(ACCENT));
                            }
                            let sel = self.selected.as_deref() == Some(v.id.as_str());
                            let text = RichText::new(format!("{}\n{}", v.name(), v.dimensions())).size(12.5);
                            if ui.selectable_label(sel, text).clicked() {
                                self.selected = Some(v.id.clone());
                                place::choose(v);
                            }
                        }
                    });
                });
            });
            ui.add_space(8.0);
            ui.vertical(|ui| {
                let Some(v) = self.selected.as_deref().and_then(library::find) else {
                    ui.label(tr("Geen voertuig gevonden.", "No vehicle found."));
                    return;
                };
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.view, View::Top, tr("Bovenaanzicht", "Plan view"));
                    ui.selectable_value(&mut self.view, View::Side, tr("Zijaanzicht", "Side view"));
                });
                let w = ui.available_width();
                draw_vehicle(ui, v, self.view, Vec2::new(w, if self.view == View::Top { 220.0 } else { 200.0 }));
                ui.add_space(6.0);
                ui.label(RichText::new(v.name()).size(15.0).strong());
                egui::Grid::new("lib-info").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, val: String| {
                        ui.label(RichText::new(k).weak());
                        ui.label(val);
                        ui.end_row();
                    };
                    row(ui, tr("Afmetingen", "Dimensions"), v.dimensions());
                    row(ui, tr("Norm / bron", "Standard / source"), if v.standard.is_empty() { "—".into() } else { v.standard.clone() });
                    row(ui, tr("Regio", "Region"), if v.region.is_empty() { "—".into() } else { v.region.clone() });
                    let axles: usize = v.units.iter().map(|u| u.axles.len()).sum();
                    row(ui, tr("Eenheden · assen", "Units · axles"), format!("{} · {axles}", v.units.len()));
                    row(ui, tr("Blok", "Block"), v.block_name(self.view));
                    if !v.estimated.is_empty() {
                        row(ui, tr("Geschat", "Estimated"), v.estimated.join(", "));
                    }
                });
                if !v.source_url.is_empty() {
                    ui.hyperlink_to(tr("Bron openen", "Open source"), &v.source_url);
                }
                if !v.notes.is_empty() {
                    ui.label(RichText::new(&v.notes).small().weak());
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let primary = |t: &str| egui::Button::new(RichText::new(t.to_string()).strong().color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(150.0, 28.0));
                    if ui.add(primary(tr("Invoegen in tekening", "Insert into drawing"))).on_hover_text(tr("Wijs in Open CAD Studio de voorkant en de rijrichting aan.", "Pick the front and the driving direction in Open CAD Studio.")).clicked() {
                        let view = self.view;
                        let what_to_do = match view {
                            View::Top => tr("Klik in de tekening waar de voorkant komt en daarna de rijrichting. Met Enter blijft de rijrichting naar rechts.", "Click where the front goes in the drawing, then the driving direction. Enter keeps it driving to the right."),
                            View::Side => tr("Klik in de tekening waar de voorkant van het voertuig komt.", "Click where the front of the vehicle goes in the drawing."),
                        };
                        self.outcome.run(ui, what_to_do, move || place::place_by_hand(v, view));
                    }
                    if ui.button(tr("Veegpad", "Swept path")).on_hover_text(tr("Langs de lijn die in de tekening is gekozen, of langs een lijn die je aanklikt.", "Along the line selected in the drawing, or along a line you click.")).clicked() {
                        let what_to_do = tr("Is er geen lijn gekozen, klik dan in de tekening op de lijn, boog of polylijn die het voertuig rijdt. Esc stopt.", "If no line is selected, click the line, arc or polyline the vehicle drives in the drawing. Esc stops.");
                        self.outcome.run(ui, what_to_do, move || place::swept_by_hand(v));
                    }
                    let catalogue = |ui: &egui::Ui, list: Vec<&'static Vehicle>| {
                        let view = self.view;
                        let what_to_do = tr("Klik in de tekening waar de linkeronderhoek van het overzicht komt.", "Click where the lower-left corner of the catalogue goes in the drawing.");
                        self.outcome.run(ui, what_to_do, move || place::catalogue_by_hand(&list, view));
                    };
                    if ui.button(tr("Overzicht van deze categorie", "Catalogue of this category")).clicked() {
                        catalogue(ui, library::vehicles().iter().filter(|other| other.category == v.category).collect());
                    }
                    if ui.button(tr("Overzicht van alle voertuigen", "Catalogue of all vehicles")).clicked() {
                        catalogue(ui, library::vehicles().iter().collect());
                    }
                });
                self.outcome.show(ui);
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} >GIS_VEHICLE {}{}", tr("Commando:", "Command:"), v.id, if self.view == View::Side { " SIDE" } else { "" })).small().monospace().weak());
            });
        });
    }
}

pub fn language_switch(ui: &mut egui::Ui) {
    let current = lang::current();
    let next = lang::next();
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Taal", "Language")).small().weak());
        for (l, label) in [(Lang::Nl, "NL"), (Lang::En, "EN")] {
            if ui.selectable_label(next == l, RichText::new(label).small()).on_hover_text(tr("Geldt na een herstart van Open CAD Studio.", "Takes effect after restarting Open CAD Studio.")).clicked() && next != l {
                if let Err(e) = lang::save(l) {
                    bridge::error(&e);
                } else {
                    bridge::info(tr("Taal opgeslagen; geldt na een herstart van Open CAD Studio.", "Language saved; it takes effect after restarting Open CAD Studio."));
                }
            }
        }
    });
    if next != current {
        let note = match next {
            Lang::En => tr("Na een herstart van Open CAD Studio wordt de taal Engels.", "After restarting Open CAD Studio the language becomes English."),
            Lang::Nl => tr("Na een herstart van Open CAD Studio wordt de taal Nederlands.", "After restarting Open CAD Studio the language becomes Dutch."),
        };
        ui.label(RichText::new(note).small().color(Color32::from_rgb(229, 192, 123)));
    }
    let mut region = crate::localisation::configured();
    let before = region;
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Standaardregio", "Default region")).small().weak());
        egui::ComboBox::from_id_salt("default-region").selected_text(region.label()).show_ui(ui, |ui| {
            for choice in crate::localisation::REGIONS {ui.selectable_value(&mut region, choice, choice.label());}
        });
    });
    if before != region {
        match crate::localisation::save(region) {
            Err(e) => bridge::error(&e),
            Ok(()) => bridge::info(tr("Standaardregio opgeslagen; herstart voor het lint. De projectregio staat bij Localisatie.", "Default region saved; restart for the ribbon. Set the drawing's region under Localisation.")),
        }
    }
}
