use ocs_plugin_api::dialog::{ButtonStyle, ControlWidth, DialogControl as Control, DialogDef, DialogRow, DialogValue as Value, TableColumnKind as Column, TextStyle, VerticalAlign};

use super::super::{num, stability::Water, tf};
use super::form::{self, Form, LAYER_TEXTS};
use super::{sketch, title, Values};
use crate::lang::tr;

const WIDTH: f32 = 1330.0;
const SECTION_TEXT_ON_ONE_LINE: usize = 46;

fn label(id: &str, text: String) -> Control {
    Control::Label { id: id.into(), text, align_h: None }
}

fn heading(text: &str) -> Control {
    Control::StyledText { text: text.into(), style: TextStyle::Heading, align_h: None }
}

fn button(id: &str, label: &str, style: ButtonStyle) -> Control {
    Control::StyledButton { id: id.into(), label: label.into(), style, action: None, align_h: None, width: None }
}

fn plain(id: &str, label: &str) -> Control {
    button(id, label, ButtonStyle::Normal)
}

fn choice(id: &str, label: &str, options: Vec<String>, default_index: usize) -> Control {
    Control::Choice { id: id.into(), label: label.into(), options, default_index }
}

fn fixed(width: f32, controls: Vec<Control>) -> Control {
    Control::sized(ControlWidth::Fixed(width), controls)
}

fn share(part: u16, control: Control) -> Control {
    Control::sized(ControlWidth::Fill(part), vec![control])
}

fn bottom(controls: Vec<Control>) -> Control {
    Control::Row { controls, align_h: None, align_v: Some(VerticalAlign::Bottom) }
}

fn listed(options: &[&str]) -> Vec<String> {
    options.iter().map(|s| s.to_string()).collect()
}

impl Form {
    fn field(&self, id: &'static str, label: &str) -> Control {
        Control::Text { id: id.into(), label: label.into(), default: self.text(id).into() }
    }

    pub fn layout(&mut self) -> DialogDef {
        self.known.clear();
        let columns = DialogRow::new(vec![fixed(sketch::SIZE[0], self.section_side()), share(1, Control::column(self.layer_side()))]);
        let calculate = tr("Berekenen", "Calculate");
        let warnings = sketch::WARNINGS.map(|(id, lines)| Control::Sketch { id: id.into(), width: sketch::WARNING_WIDTH, height: sketch::WARNING_HEIGHT * lines as f32, items: Vec::new() });
        let said = Control::sized(ControlWidth::Fill(1), [label("status", String::new())].into_iter().chain(warnings).collect());
        let lengthen = plain("lengthen", tr("Doorsnede verlengen en opnieuw berekenen", "Lengthen the section and calculate again"));
        let answer = DialogRow::new(vec![said, lengthen, button("calculate", calculate, ButtonStyle::Primary), plain("not_yet", calculate)]);
        let mut dialog = DialogDef::new(title())
            .width(WIDTH)
            .submit_label(tr("Doorsnede tekenen", "Draw section"))
            .cancel_label(tr("Sluiten", "Close"))
            .validate_on_submit(true)
            .with_row(answer.with_align_v(VerticalAlign::Top))
            .with_row(columns.with_align_v(VerticalAlign::Top))
            .disabled("not_yet")
            .column_widths("layers", vec![24, 240, 90, 90, 100, 80, 70, 126])
            .placeholder("left", self.when_empty("left", tr("droog", "dry")))
            .placeholder("right", self.when_empty("right", tr("droog", "dry")))
            .placeholder("load", self.when_empty("load", tr("geen", "none")))
            .placeholder("from", self.when_empty("from", ""))
            .placeholder("to", self.when_empty("to", ""))
            .placeholder("longer_left", self.when_empty("longer_left", "0"))
            .placeholder("longer_right", self.when_empty("longer_right", "0"))
            .placeholder("points", "0:2,5; 40:0")
            .tooltip("depth", tr("Glijcirkels die ondieper blijven dan dit tellen niet mee.", "Slip circles that stay shallower than this do not count."));
        for (key, v) in self.live() {
            let id = key.split(':').next().unwrap_or(&key).to_string();
            match v {
                Value::Text(now) => set_text(&mut dialog.rows, &id, &now),
                Value::Sketch(marks) => set_sketch(&mut dialog.rows, &id, &marks),
                Value::Visible(false) => dialog = dialog.hidden(id),
                Value::Enabled(false) => dialog = dialog.disabled(id),
                _ => {}
            }
        }
        dialog
    }

    fn section_side(&self) -> Vec<Control> {
        let [width, height] = sketch::SIZE;
        vec![
            bottom(vec![share(1, label("section", String::new())), plain("pick", tr("Andere lijn of as…", "Another line or alignment…"))]),
            bottom(vec![
                share(5, choice("across", tr("Doorsnede", "Section"), listed(&[tr("langs de lijn", "along the line"), tr("haaks op de as", "square to the alignment")]), usize::from(self.inputs.across))),
                share(4, self.field("station", tr("Kilometrering (m)", "Station (m)"))),
                share(3, self.field("width_left", tr("Links (m)", "Left (m)"))),
                share(3, self.field("width_right", tr("Rechts (m)", "Right (m)"))),
            ]),
            Control::Sketch { id: "sketch".into(), width, height, items: Vec::new() },
            bottom(vec![
                share(1, self.field("left", tr("Water links (m)", "Water on the left (m)"))),
                share(1, self.field("right", tr("Water rechts (m)", "Water on the right (m)"))),
                self.water_popup(),
            ]),
            bottom(vec![
                share(1, self.field("load", tr("Bovenbelasting (kPa)", "Surcharge (kPa)"))),
                share(1, self.field("from", tr("van (m)", "from (m)"))),
                share(1, self.field("to", tr("tot (m)", "to (m)"))),
            ]),
            bottom(vec![
                share(1, choice("method", tr("Methode", "Method"), listed(&["Bishop", "Fellenius"]), self.inputs.method)),
                share(1, self.field("depth", tr("Min. diepte (m)", "Min. depth (m)"))),
                share(1, self.field("longer_left", tr("Verleng links (m)", "Lengthen left (m)"))),
                share(1, self.field("longer_right", tr("Verleng rechts (m)", "Lengthen right (m)"))),
            ]),
        ]
    }

    fn water_popup(&self) -> Control {
        let kinds = [
            tr("rechte lijn vanaf het buitenwater", "straight line from the outside water"),
            tr("één peil", "one level"),
            tr("eigen punten", "your own points"),
        ];
        Control::Popup {
            id: "water_line".into(),
            controls: vec![
                plain("water_button", tr("Waterlijn…", "Water line…")),
                Control::RadioGroup {
                    id: "water".into(),
                    label: tr("Grondwater in de dijk", "Groundwater in the dike").into(),
                    options: listed(&kinds),
                    default_index: self.inputs.water,
                    horizontal: false,
                },
                self.field("inside", tr("Peil (m)", "Level (m)")),
                self.field("points", tr("Punten, afstand:peil (m)", "Points, distance:level (m)")),
            ],
            width: Some(300.0),
        }
    }

    fn sets_popup(&self) -> Control {
        let mut controls = vec![plain("sets_button", tr("Bewaarde lagen…", "Saved layers…"))];
        let names = self.set_names().unwrap_or_else(|why| {
            controls.push(label("sets_problem", why));
            Vec::new()
        });
        if !names.is_empty() {
            controls.push(Control::ListBox {
                id: "set".into(),
                label: tr("Bewaarde lagen", "Saved layers").into(),
                options: names,
                default_selected: vec![self.set],
                multi_select: false,
                height: Some(110.0),
            });
            controls.push(Control::row(vec![plain("open_set", tr("Openen", "Open")), plain("remove_set", tr("Verwijderen", "Delete"))]));
        }
        controls.push(self.field("set_name", tr("Naam", "Name")));
        controls.push(plain("save_set", tr("Deze lagen bewaren", "Save these layers")));
        Control::Popup { id: "sets".into(), controls, width: Some(260.0) }
    }

    fn layer_field(&self, n: usize, label: &str) -> Control {
        Control::Text { id: LAYER_TEXTS[n].into(), label: label.into(), default: self.layer().cells(self.selected == 0)[n].clone() }
    }

    fn layer_side(&self) -> Vec<Control> {
        let names = [tr("Naam", "Name"), tr("Boven (m)", "Top (m)"), "γ (kN/m³)", "γsat (kN/m³)", "c' (kPa)", "φ' (°)"];
        let one = |n: usize, width: f32| fixed(width, vec![self.layer_field(n, names[n])]);
        let typical = choice("typical", tr("Richtwaarden", "Typical values"), form::typical_names(), self.layer().typical);
        let checked = Control::Checkbox { id: "checked".into(), label: tr("gecontroleerd", "checked").into(), default: self.layer().is_checked() };
        let headers = [""].into_iter().chain(names).chain([tr("Waarden", "Values")]).map(String::from).collect::<Vec<_>>();
        let columns = vec![Column::ReadOnly; headers.len()];
        let base = tr("Onderkant van de laatste laag (m)", "Base of the last layer (m)");
        vec![
            bottom(vec![fixed(100.0, vec![heading(tr("Grondlagen", "Soil layers"))]), share(1, label("taken_over", String::new())), fixed(200.0, vec![self.field("base", base)]), plain("add", tr("+ Laag", "+ Layer")), self.sets_popup()]),
            bottom(vec![one(0, 140.0), fixed(180.0, vec![typical]), one(1, 72.0), one(2, 72.0), one(3, 82.0), one(4, 56.0), one(5, 52.0), checked]),
            Control::TypedTable { id: "layers".into(), label: None, headers, rows: self.rows(), allow_add: false, allow_delete: true, columns },
            label("water_note", String::new()),
        ]
    }

    pub fn live(&mut self) -> Values {
        let layer = self.layer_values();
        let mut values: Values = layer.clone().into_iter().filter(|(key, now)| self.known.get(key) != Some(now)).collect();
        self.known.extend(layer);
        values.insert("top:enabled".into(), Value::Enabled(self.selected > 0));
        values.insert("checked:visible".into(), Value::Visible(self.layer().typical > 0));
        let mut say = |id: &str, text: String| {
            values.insert(format!("{id}:visible"), Value::Visible(!text.is_empty()));
            values.insert(id.into(), Value::Text(text));
        };
        let asked = self.request();
        say("section", self.section_text());
        say("status", self.status(asked.as_ref().err()));
        let calculation = self.result.as_ref().map(|(_, c)| c);
        say("water_note", self.water_text());
        say("taken_over", self.taken_over_text().into());
        values.insert("sketch".into(), Value::Sketch(self.sketch()));
        let warnings = sketch::warnings(self.warnings());
        let fitting = sketch::WARNINGS.iter().position(|(_, lines)| warnings.len() <= *lines);
        for (i, (id, _)) in sketch::WARNINGS.iter().enumerate() {
            values.insert(format!("{id}:visible"), Value::Visible(fitting == Some(i)));
            values.insert((*id).into(), Value::Sketch(warnings.clone()));
        }
        let ready = asked.is_ok() && !self.calculating;
        values.insert("calculate".into(), Value::Visible(ready));
        values.insert("not_yet".into(), Value::Visible(!ready));
        let extension = self.extension().ok();
        values.insert("lengthen".into(), Value::Visible(calculation.is_some_and(|c| Some(c.extension) != extension)));
        for id in ["station", "width_left", "width_right"] {
            values.insert(id.into(), Value::Visible(self.inputs.across));
        }
        values.insert("inside".into(), Value::Visible(self.inputs.water == form::LEVEL));
        values.insert("points".into(), Value::Visible(self.inputs.water == form::POINTS));
        values
    }

    fn section_text(&self) -> String {
        match (&self.profile, self.surface()) {
            (Some(profile), Some(_)) => {
                let [from, to] = profile.ends();
                let extent = if profile.whole() { format!("{} m", num(to - from, 2)) } else { tf!("maaiveld van {} tot {} m", "ground from {} to {} m", num(from, 2), num(to, 2)) };
                format!("{} · {extent}", shortened(profile.name(), SECTION_TEXT_ON_ONE_LINE.saturating_sub(extent.chars().count() + 3)))
            }
            _ => String::new(),
        }
    }

    fn taken_over_text(&self) -> &'static str {
        if self.inputs.layers_taken_over { tr("Grondlagen overgenomen van de vorige lijn", "Soil layers taken over from the previous line") } else { "" }
    }

    fn status(&self, missing: Option<&String>) -> String {
        if self.calculating {
            return tr("De maatgevende glijcirkel wordt gezocht…", "Searching for the governing slip circle…").into();
        }
        if let Some(why) = self.failed.as_ref().or(missing) {
            return why.clone();
        }
        match (&self.result, self.draw_early) {
            (Some((_, calculation)), _) => self.result_text(calculation),
            (None, true) => tr("Bereken eerst de doorsnede, daarna kun je hem tekenen.", "Calculate first, then draw the section.").into(),
            (None, false) => tr("Alles is ingevuld.", "Everything is filled in.").into(),
        }
    }

    fn result_text(&self, calculation: &super::section::Calculation) -> String {
        let sides = calculation.directions().map(|[left, right]| tf!(" · naar links {left} · naar rechts {right}", " · sliding left {left} · sliding right {right}")).unwrap_or_default();
        format!("{} {}{sides} · {}", if self.inputs.method == 1 { "Fellenius" } else { "Bishop" }, calculation.factor(), calculation.other_text())
    }

    fn water_text(&self) -> String {
        let Ok(line) = self.water_line() else { return String::new() };
        let bends: Vec<String> = line.iter().map(|[x, z]| tf!("{} m op {} m", "{} m at {} m", crate::hoogte::nap(*z, 2), num(*x, 2))).collect();
        format!("{} {}", tr("Waterlijn:", "Water line:"), if bends.len() > 6 { tf!("{} punten", "{} points", bends.len()) } else { bends.join(", ") })
    }

    fn warnings(&self) -> Vec<String> {
        let mut warnings = match (&self.result, &self.profile) {
            (Some((_, calculation)), _) => calculation.warnings(),
            (None, Some(profile)) => profile.gap_warning().into_iter().chain(self.both_banks_warning()).collect(),
            (None, None) => Vec::new(),
        };
        warnings.extend(self.estimates_warning());
        warnings.extend(self.older_warning());
        warnings.extend(self.profile.iter().flat_map(|profile| profile.notes()).map(String::from));
        warnings
    }

    fn older_warning(&self) -> Option<String> {
        let first = self.older.first()?;
        let more = match self.older.len() - 1 {
            0 => String::new(),
            n => tf!(" en nog {n}", " and {n} more"),
        };
        Some(tf!(
            "Al in de tekening, wordt niet vervangen: {first}{more}. Getekend met 2026.52.3 of ouder, of gekopieerd. Hoort het bij deze doorsnede, wis het dan zelf.",
            "Already in the drawing, not replaced: {first}{more}. Drawn with 2026.52.3 or older, or copied. If it belongs to this section, erase it yourself."
        ))
    }

    fn both_banks_warning(&self) -> Option<String> {
        Water::new(self.surface()?, self.water_line().ok()?).supporting_banks(self.surface()?).map(|_| {
            tr(
                "Water aan beide kanten steunt de dijk. Met water aan één kant kan F veel lager zijn, reken dat ook door.",
                "Water on both sides supports the dike. With water on one side only F can be much lower, so calculate that too.",
            )
            .into()
        })
    }

    fn estimates_warning(&self) -> Option<String> {
        let names: Vec<&str> = self.inputs.layers.iter().filter(|l| l.is_estimated()).map(|l| l.fields[0].trim()).collect();
        let which = match names.len() {
            0 => return None,
            1..=3 => names.join("; "),
            n => tf!("{n} lagen", "{n} layers"),
        };
        Some(tf!("≈ Schatting: {which}. Vergelijk met je grondonderzoek en vink de laag dan aan als gecontroleerd.", "≈ Estimate: {which}. Compare with your site data, then tick the layer as checked."))
    }
}

fn shortened(name: &str, most: usize) -> String {
    if name.chars().count() <= most { name.into() } else { name.chars().take(most.saturating_sub(1)).chain(['…']).collect() }
}

fn every<'a>(controls: &'a mut [Control], visit: &mut dyn FnMut(&mut Control)) {
    for control in controls {
        visit(control);
        match control {
            Control::Row { controls, .. } | Control::Column { controls, .. } | Control::Sized { controls, .. } | Control::Popup { controls, .. } => every(controls, visit),
            _ => {}
        }
    }
}

fn set_text(rows: &mut [DialogRow], id: &str, now: &str) {
    for row in rows {
        every(&mut row.controls, &mut |control| {
            if let Control::Label { id: own, text, .. } = control {
                if own == id {
                    *text = now.into();
                }
            }
        });
    }
}

fn set_sketch(rows: &mut [DialogRow], id: &str, marks: &[ocs_plugin_api::dialog::SketchItem]) {
    for row in rows {
        every(&mut row.controls, &mut |control| {
            if let Control::Sketch { id: own, items, .. } = control {
                if own == id {
                    *items = marks.to_vec();
                }
            }
        });
    }
}
