use std::collections::BTreeSet;

use eframe::egui::{self, Color32, RichText, Vec2};

use super::app::{group, job_status, list_frame, page_header, primary_button, ERR_RED};
use super::jobs::{poll, Job};
use crate::by_property::{self, Answer, Asked, Doing, Found, Known, Objects, Offered, OfferedProperty, Question};
use crate::lang::{tr, tr_format};

pub(super) const SIZE: [f32; 2] = [480.0, 800.0];
pub(super) const AT_LEAST: [f32; 2] = [420.0, 400.0];

#[derive(Default)]
pub struct PropertyPage {
    known: Option<Known>,
    reading: Option<Job<Known>>,
    doing: Option<Job<Answer>>,
    wanted: Option<(String, Option<String>)>,
    only_selected: bool,
    find: String,
    chosen: Option<(String, String)>,
    least: String,
    most: String,
    is: BTreeSet<String>,
    found: Option<(Question, Found)>,
    said: Option<Result<Answer, String>>,
    in_front: bool,
}

fn number(told: &str) -> Result<Option<f64>, String> {
    let told = told.trim();
    if told.is_empty() {
        return Ok(None);
    }
    told.replace(',', ".").parse().map(Some).map_err(|_| tr_format!("'{told}' is geen getal", "'{told}' is not a number"))
}

impl PropertyPage {
    pub(super) fn open(&mut self, property: Option<(String, Option<String>)>, only_selected: bool) {
        self.wanted = property;
        self.only_selected = only_selected;
        self.said = None;
        self.read();
    }

    pub(super) fn read(&mut self) {
        if self.doing.is_none() {
            self.reading = Some(Job::spawn(tr("Tekening lezen…", "Reading the drawing…"), |_| by_property::known()));
        }
    }

    fn follow(&mut self, ui: &egui::Ui) {
        let in_front = ui.ctx().input(|i| i.focused);
        let came_back = in_front && !std::mem::replace(&mut self.in_front, in_front);
        if came_back && self.reading.is_none() || self.known.is_none() && self.reading.is_none() && self.said.is_none() {
            self.read();
        }
        match poll(&mut self.reading) {
            Some(Ok(known)) => {
                if let Some((property, group)) = self.wanted.take() {
                    match known.all.chosen(&property, group.as_deref()) {
                        Ok(chosen) => self.choose(chosen),
                        Err(e) => self.said = Some(Err(e)),
                    }
                }
                self.known = Some(known);
                self.found = None;
            }
            Some(Err(e)) => self.said = Some(Err(e)),
            None => {}
        }
        if let Some(said) = poll(&mut self.doing) {
            self.said = Some(said);
            self.read();
        }
    }

    fn choose(&mut self, chosen: (String, String)) {
        self.chosen = Some(chosen);
        self.least.clear();
        self.most.clear();
        self.is.clear();
        self.found = None;
        self.said = None;
    }

    fn objects(&self) -> Option<&Objects> {
        self.known.as_ref().map(|known| if self.only_selected { &known.selected } else { &known.all })
    }

    fn question(&self) -> Result<Option<Question>, String> {
        let Some((group, key)) = &self.chosen else { return Ok(None) };
        let asked = Asked { least: number(&self.least)?, most: number(&self.most)?, is: self.is.iter().cloned().collect(), word_for_word: true };
        Ok(Some(Question { group: Some(group.clone()), key: key.clone(), asked }))
    }

    fn start(&mut self, question: Question, doing: Doing) {
        let only_selected = self.only_selected;
        self.said = None;
        self.doing = Some(Job::spawn(tr("Bezig…", "Working…"), move |_| by_property::act(&question, only_selected, doing, None)));
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui) {
        self.follow(ui);
        let question = self.question();
        if let Ok(Some(question)) = &question {
            if self.found.as_ref().is_none_or(|(of, _)| of != question) {
                self.found = self.objects().map(|objects| (question.clone(), objects.found(question)));
            }
        }
        egui::Panel::bottom("property-actions").frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 8))).show(ui, |ui| self.actions(ui, &question));
        if self.doing.is_some() || self.said.is_some() {
            egui::Panel::bottom("property-answer").frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 8))).show(ui, |ui| self.answer(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| egui::ScrollArea::vertical().show(ui, |ui| {
            page_header(ui, "property", tr("Op eigenschap", "By property"), tr("Vind objecten op wat ervan bekend is.", "Find objects by what is known of them."));
            if self.known.is_none() {
                ui.horizontal(|ui| job_status(ui, &self.reading));
                return;
            }
            self.which_objects(ui);
            self.which_property(ui);
            self.which_values(ui, &question);
        }));
    }

    fn which_objects(&mut self, ui: &mut egui::Ui) {
        let Some(known) = &self.known else { return };
        let (all, selected) = (known.all.count(), known.selected.count());
        group(ui, tr("1. Welke objecten", "1. Which objects"), |ui| {
            ui.horizontal(|ui| {
                let before = self.only_selected;
                ui.radio_value(&mut self.only_selected, false, tr_format!("Alles in de tekening ({all})", "Everything in the drawing ({all})"));
                ui.radio_value(&mut self.only_selected, true, tr_format!("De selectie ({selected})", "The selection ({selected})"));
                if before != self.only_selected {
                    self.found = None;
                }
            });
        });
    }

    fn which_property(&mut self, ui: &mut egui::Ui) {
        const MANY: usize = 12;
        let offered: Vec<Offered> = self.objects().map(Objects::offered).unwrap_or_default();
        let height = (ui.available_height() - 230.0).max(120.0);
        let mut chosen = None;
        group(ui, tr("2. Welke eigenschap", "2. Which property"), |ui| {
            if offered.is_empty() {
                ui.label(match self.only_selected {
                    true => tr("Van wat er geselecteerd is, zijn geen eigenschappen bekend. Selecteer objecten in de tekening.", "No properties are known of what is selected. Select objects in the drawing."),
                    false => tr("In deze tekening staan geen objecten met eigenschappen. Haal eerst gegevens op, bijvoorbeeld de 3D BAG.", "This drawing has no objects with properties. Get data first, for example the 3D BAG."),
                });
                return;
            }
            if offered.iter().map(|group| group.properties.len()).sum::<usize>() > MANY {
                ui.add(egui::TextEdit::singleline(&mut self.find).hint_text(tr("zoek een eigenschap", "find a property")).desired_width(f32::INFINITY));
            }
            let find = self.find.trim().to_lowercase();
            list_frame(ui, height, "properties", |ui| {
                ui.set_min_height(height);
                for Offered { group, objects, properties } in &offered {
                    let shown: Vec<&OfferedProperty> = properties.iter().filter(|property| property.name.to_lowercase().contains(&find) || group.to_lowercase().contains(&find)).collect();
                    if shown.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(format!("{group} ({objects})")).strong());
                    for property in shown {
                        let is_chosen = self.chosen.as_ref().is_some_and(|(of, key)| of == group && *key == property.key);
                        if row(ui, property, *objects, is_chosen).clicked() {
                            chosen = Some((group.clone(), property.key.clone()));
                        }
                    }
                    ui.add_space(6.0);
                }
            });
        });
        if let Some(chosen) = chosen {
            self.choose(chosen);
        }
    }

    fn property(&self) -> Option<OfferedProperty> {
        let ((group, key), objects) = self.chosen.as_ref().zip(self.objects())?;
        objects.offered().into_iter().filter(|offered| offered.group == *group).flat_map(|offered| offered.properties).find(|property| property.key == *key)
    }

    fn which_values(&mut self, ui: &mut egui::Ui, question: &Result<Option<Question>, String>) {
        let (unit, meaning) = self.property().map(|property| (property.unit, property.meaning)).unwrap_or_default();
        group(ui, tr("3. Welke waarde", "3. Which value"), |ui| {
            let Some((_, found)) = &self.found else {
                ui.label(RichText::new(tr("Kies eerst een eigenschap.", "Choose a property first.")).weak());
                return;
            };
            if !meaning.is_empty() {
                ui.add(egui::Label::new(&meaning).wrap());
            }
            if let Some([lowest, highest]) = &found.range {
                ui.horizontal(|ui| {
                    for (name, told) in [(tr("Minstens", "At least"), &mut self.least), (tr("Hoogstens", "At most"), &mut self.most)] {
                        ui.label(name);
                        ui.add(egui::TextEdit::singleline(told).desired_width(70.0));
                        ui.label(&unit);
                        ui.add_space(8.0);
                    }
                });
                ui.label(RichText::new(tr_format!("Leeg is geen grens. Hier: van {lowest} tot {highest}.", "Empty is no limit. Here: from {lowest} to {highest}.")).small().weak());
            } else if found.words.is_empty() {
                ui.label(tr("Van deze objecten is die eigenschap niet bekend.", "That property is not known of these objects."));
            } else {
                let row_height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().id_salt("values").max_height(120.0).auto_shrink([false, true]).show_rows(ui, row_height, found.words.len(), |ui, rows| {
                    for (word, n) in &found.words[rows] {
                        let mut on = self.is.contains(word);
                        if ui.checkbox(&mut on, format!("{word} ({n})")).changed() {
                            if on {
                                self.is.insert(word.clone());
                            } else {
                                self.is.remove(word);
                            }
                        }
                    }
                });
                ui.label(RichText::new(tr("Niets aangevinkt is alles waarvan het bekend is.", "Nothing ticked is all of which it is known.")).small().weak());
            }
            ui.add_space(4.0);
            match question {
                Err(e) => ui.colored_label(ERR_RED, e),
                Ok(_) => ui.add(egui::Label::new(RichText::new(&found.told).strong()).wrap()),
            };
        });
    }

    fn actions(&mut self, ui: &mut egui::Ui, question: &Result<Option<Question>, String>) {
        let free = self.doing.is_none() && self.known.is_some();
        let asking = question.as_ref().ok().cloned().flatten().filter(|_| free);
        let hits = self.found.as_ref().is_some_and(|(_, found)| found.hits > 0);
        let mut asked = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding.x = 8.0;
            let does = [
                (Doing::Colour, tr("Kleuren", "Colour"), tr("Kleurt deze objecten naar hun waarde en zet een legenda in de tekening", "Colours these objects by their value and puts a legend in the drawing")),
                (Doing::Label, tr("Labels zetten", "Label"), tr("Schrijft de waarde bij elk object", "Writes the value at each object")),
                (Doing::Table, tr("Tabel tekenen", "Draw a table"), tr("Zet aantallen en totalen in de tekening", "Puts counts and totals in the drawing")),
            ];
            let select = ui.add_enabled(asking.is_some() && hits, primary_button(tr("Selecteren", "Select"))).on_hover_text(tr("Selecteert deze objecten in de tekening", "Selects these objects in the drawing"));
            if select.clicked() {
                asked = Some(Doing::Select);
            }
            for (doing, name, tip) in does {
                if ui.add_enabled(asking.is_some() && (hits || doing == Doing::Table), egui::Button::new(name).min_size(Vec2::new(0.0, 28.0))).on_hover_text(tip).clicked() {
                    asked = Some(doing);
                }
            }
        });
        if let Some((question, doing)) = asking.zip(asked) {
            self.start(question, doing);
        }
        let (coloured, labelled) = self.known.as_ref().map_or((false, false), |known| (known.coloured, known.labelled));
        ui.horizontal(|ui| {
            for (there, doing, name) in [(coloured, Doing::Uncolour, tr("Eigen kleuren terug", "Own colours back")), (labelled, Doing::Unlabel, tr("Labels weghalen", "Remove labels"))] {
                if ui.add_enabled(free && there, egui::Button::new(name)).clicked() {
                    self.start(Question { group: None, key: String::new(), asked: Asked::default() }, doing);
                }
            }
        });
    }

    fn answer(&self, ui: &mut egui::Ui) {
        if self.doing.is_some() {
            ui.horizontal(|ui| job_status(ui, &self.doing));
        }
        match &self.said {
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(e).color(ERR_RED)).wrap());
            }
            Some(Ok(answer)) => {
                ui.add(egui::Label::new(&answer.done).wrap());
                for class in &answer.legend {
                    ui.horizontal(|ui| {
                        let (r, g, b) = class.colour;
                        let (at, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                        ui.painter().rect_filled(at, 2.0, Color32::from_rgb(r, g, b));
                        ui.label(format!("{}: {}", class.name, class.objects));
                    });
                }
            }
            None => {}
        }
    }
}

fn row(ui: &mut egui::Ui, property: &OfferedProperty, objects: usize, is_chosen: bool) -> egui::Response {
    let name = if property.unit.is_empty() { property.name.clone() } else { format!("{} ({})", property.name, property.unit) };
    let known = if property.known == objects { String::new() } else { tr_format!("bekend van {}", "known of {}", property.known) };
    let (name, known) = match is_chosen {
        true => (RichText::new(name).strong(), RichText::new(known).small().strong()),
        false => (RichText::new(name), RichText::new(known).small().weak()),
    };
    let button = egui::Button::new(name).right_text(known).selected(is_chosen).frame_when_inactive(is_chosen).min_size(Vec2::new(ui.available_width(), 22.0));
    let answer = ui.add(button);
    if property.meaning.is_empty() { answer } else { answer.on_hover_text(&property.meaning) }
}
