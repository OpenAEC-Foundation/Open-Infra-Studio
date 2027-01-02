use super::*;
use crate::sources::meaning;
const FACTS_HEIGHT: usize = 216;
const LOST_AT_MOST: usize = 4;

fn in_two(line: &str) -> Option<(&str, &str)> {
    line.split_once(": ").filter(|(title, _)| title.chars().count() <= 32)
}

fn fact(line: &str) -> Control {
    let Some((title, value)) = in_two(line) else { return muted(line) };
    let value = Control::StyledText { text: value.into(), style: TextStyle::Normal, align_h: None };
    Control::Row {
        controls: vec![Control::sized(ControlWidth::Fixed(104.), vec![muted(title)]), half(vec![value])],
        align_h: None,
        align_v: Some(VerticalAlign::Top),
    }
}

fn height(line: &str) -> usize {
    let lines = |text: &str, width: usize| text.chars().count().div_ceil(width);
    8 + 16 * in_two(line).map_or_else(|| lines(line, 58), |(title, value)| lines(title, 17).max(lines(value, 40)))
}

fn facts(fields: &mut Vec<Control>, mut all: Vec<String>, page: usize) {
    all.sort_by_key(|line| in_two(line).is_none());
    let mut pages = vec![Vec::new()];
    let mut used = 0;
    for line in all {
        let height = height(&line);
        if used > 0 && used + height > FACTS_HEIGHT {
            pages.push(vec![]);
            used = 0;
        }
        used += height;
        pages.last_mut().unwrap().push(fact(&line));
    }
    let count = pages.len();
    let page = page.min(count - 1);
    fields.append(&mut pages[page]);
    if count > 1 {
        let mut controls = vec![];
        if page > 0 {
            controls.push(button("less", tr("Vorige", "Previous")));
        }
        controls.push(label("page", format!("{} / {count}", page + 1)));
        if page + 1 < count {
            controls.push(button("more", tr("Meer", "More")));
        }
        fields.push(Control::row(controls));
    }
}

fn in_parts(line: String) -> Vec<String> {
    const PART: usize = 420;
    let mut parts = vec![String::new()];
    for word in line.split_inclusive(", ") {
        if parts.last().is_some_and(|part| !part.is_empty() && part.chars().count() + word.chars().count() > PART) {
            parts.push(String::new());
        }
        parts.last_mut().unwrap().push_str(word);
    }
    parts
}

fn not_taken_over(fields: &mut Vec<Control>, lost: &[String], unused: &[String], further: usize) {
    if lost.is_empty() && unused.is_empty() {
        return;
    }
    let how_many = if lost.len() > 1 { format!(" ({})", lost.len()) } else { String::new() };
    fields.push(Control::StyledText { text: format!("{}{how_many}", tr("Niet overgenomen", "Not taken over")), style: TextStyle::Strong, align_h: None });
    let warning = |text: String| Control::StyledText { text, style: TextStyle::Warning, align_h: None };
    fields.extend(lost.iter().take(LOST_AT_MOST).map(|line| warning(meaning::in_short(line))));
    if further > 0 {
        fields.push(button("omitted", &format!("{} ({further})", tr("Bekijk alles", "See all"))));
        return;
    }
    let title = tr("Niet gebruikt", "Not used");
    match unused {
        [] => {}
        [_] | [_, _] => fields.push(muted(format!("{title}: {}", unused.join(", ")))),
        _ => fields.push(button("omitted", &format!("{title} ({})", unused.len()))),
    }
}

fn level(mut dialog: DialogDef) -> DialogDef {
    let controls = std::mem::take(&mut dialog.rows)
        .into_iter()
        .map(|row| match <[Control; 1]>::try_from(row.controls) {
            Ok([control]) => control,
            Err(controls) => Control::Row { controls, align_h: row.align_h, align_v: row.align_v },
        })
        .collect();
    let height = Control::sized(ControlWidth::Fixed(1.), vec![Control::Sketch { id: "frame".into(), width: 1., height: 410., items: Vec::new() }]);
    dialog.with_row(DialogRow::new(vec![half(controls), height]).with_align_v(VerticalAlign::Top))
}

fn dialog() -> DialogDef {
    DialogDef::new(title())
        .width(720.)
        .searchable("kind")
        .searchable("resume")
        .submit_label(tr("Volgende", "Next"))
        .cancel_label(tr("Sluiten", "Close"))
        .validate_on_submit(true)
}

impl Window {
    pub(super) fn layout(&self) -> DialogDef {
        let mut contents = self.contents();
        if self.interrupted {
            let notice = contents.rows.iter_mut().flat_map(|row| &mut row.controls).find_map(|control| match control {
                Control::Label { id, text, .. } if id == "notice" => Some(text),
                _ => None,
            });
            if let Some(text) = notice {
                *text = tr(
                    "Een andere opdracht had dit venster onderbroken. Je antwoorden staan er nog. Ga hier verder.",
                    "Another command interrupted this window. Your answers are still here. Carry on from here.",
                )
                .into();
            }
        }
        level(contents)
    }

    fn contents(&self) -> DialogDef {
        let d = dialog();
        if let Some(why) = &self.failure {
            return d
                .submit_label(tr("Terug", "Back"))
                .with_control(heading(tr("Controleer deze bron", "Check this source")))
                .with_control(label("reason", why));
        }
        let Some(site) = &self.site else {
            return d.submit_label(tr("Projectlocatie kiezen", "Choose project location")).with_control(label(
                "notice",
                if self.changed {
                    tr("De tekening is veranderd, kies de projectlocatie opnieuw.", "The drawing changed, so choose the project location again.")
                } else {
                    tr("Kies eerst de plek voor je bron.", "Choose a project location first.")
                },
            ));
        };
        if let Some(session) = &self.session {
            return self.review(d, session, site);
        }
        if self.loading.is_some() {
            return d
                .with_control(button("back", tr("Terug", "Back")))
                .with_control(project(site))
                .with_control(label("notice", tr("We bekijken de bron…", "Reading the source…")))
                .with_control(Control::Sketch { id: "site".into(), width: 272., height: 202., items: vec![] })
                .hidden("site");
        }
        if let Some(points) = &self.input.coordinates {
            return position::layout(d, points, site);
        }
        if !self.input.layers.is_empty() {
            return d
                .with_control(button("back", tr("Terug", "Back")))
                .with_control(heading(tr("Deze bron heeft meerdere lagen.", "This source has several layers.")))
                .with_control(Control::ListBox {
                    id: "layer".into(),
                    label: tr("Welke laag wil je tekenen?", "Which layer do you want to draw?").into(),
                    options: self.input.layers.iter().map(|(_, title)| compact(title, 76)).collect(),
                    default_selected: vec![],
                    multi_select: false,
                    height: Some(210.),
                })
                .with_control(label("notice", ""));
        }
        let mut d = d
            .with_control(heading(tr("Waar staat de bron?", "Where is the source?")))
            .with_control(Control::FilePicker {
                id: "address".into(),
                label: tr("Adres of bestand", "Address or file").into(),
                default_path: self.input.address.clone(),
                filter_name: tr("Kaarten en bestanden", "Maps and data").into(),
                extensions: "geojson json csv gpkg shp zip gml xml tif tiff las laz".split_whitespace().map(str::to_owned).collect(),
                save: false,
            })
            .with_control(muted(tr(
                "Bijvoorbeeld de link van een kaartdienst, een downloadlink of een bestand.",
                "For example the link of a map service, a download link or a file.",
            )))
            .with_control(Control::Choice {
                id: "kind".into(),
                label: tr("Wat wil je tekenen?", "What do you want to draw?").into(),
                options: self.kinds.iter().map(|(_, label)| label.clone()).collect(),
                default_index: self.input.kind,
            })
            .with_control(muted(tr(
                "Klik of typ om te kiezen. Kies bij een bestand met objecten de soort, bijvoorbeeld perceel of put.",
                "Click or type to choose. For a file of objects, choose the type, such as parcel or manhole.",
            )));
        if !self.drafts.is_empty() {
            d = d.with_control(Control::Choice {
                id: "resume".into(),
                label: tr("Doorgaan met een eerder begonnen bron", "Continue an unfinished source").into(),
                options: std::iter::once(tr("Nieuwe bron", "New source").into())
                    .chain(self.drafts.iter().map(|(_, name)| compact(name, 55)))
                    .collect(),
                default_index: self.input.resume,
            });
        }
        let notice = if self.changed { changed_place() } else { "" };
        d.with_control(project(site)).with_control(label("notice", notice))
    }

    fn review(&self, mut d: DialogDef, s: &Session, site: &Site) -> DialogDef {
        let form = &s.form;
        d = d
            .with_control(Control::row(vec![
                button("back", tr("Terug", "Back")),
                half(vec![text("name", tr("Naam in Mijn bronnen", "Name in My sources"), &self.name)]),
            ]))
            .with_control(project(site));
        let mut drawing = if let Some(pic) = &s.sample.picture {
            vec![Control::Svg { id: "picture".into(), svg: pic.svg.clone(), height: Some(188.) }, label("caption", &pic.caption)]
        } else {
            vec![Control::Sketch { id: "site".into(), width: 272., height: 202., items: s.sample.draw(form, self.selected) }]
        };
        let address = url::Url::parse(&form.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| form.url.clone());
        drawing.push(label("source", format!("{} · {}", compact(&address, 26), s.sample.crs)));
        if s.sample.picture.is_none() {
            drawing.push(label("shown", s.sample.caption(form)))
        }
        let mut fields = Vec::new();
        if let Some(q) = form.questions.first() {
            if !q.codes.is_empty() {
                fields.extend(questions::codes(q, &self.typed));
            } else if q.multiple {
                fields.extend(questions::extra(q, form, &self.typed));
            } else {
                let names = questions::options(q);
                fields.push(heading(&q.ask));
                fields.extend(questions::help(q, form).map(muted));
                if !names.is_empty() {
                    if questions::paired(q) {
                        for (i, c) in q.choices.iter().enumerate() {
                            let (name, example) = questions::example(c, form);
                            fields.push(Control::RadioGroup {
                                id: format!("pick{i}"),
                                label: String::new(),
                                options: vec![name],
                                default_index: if i == self.selected { 0 } else { usize::MAX },
                                horizontal: false,
                            });
                            if !example.is_empty() {
                                fields.push(muted(example));
                            }
                        }
                    } else if questions::radios(&names) {
                        fields.push(Control::RadioGroup {
                            id: "choice".into(),
                            label: String::new(),
                            options: names,
                            default_index: self.selected,
                            horizontal: false,
                        });
                    } else {
                        let unit = q.claim.ends_with(".unit");
                        if !unit {
                            d = d.searchable("choice");
                        }
                        fields.push(Control::Choice {
                            id: "choice".into(),
                            label: tr("Kies", "Choose").into(),
                            options: std::iter::once(tr("Kies een antwoord", "Choose an answer").into())
                                .chain(names.iter().map(|name| compact(name, 39)))
                                .collect(),
                            default_index: self.selected.wrapping_add(1),
                        });
                        if !unit {
                            fields.push(label("example", names.get(self.selected).map(|name| compact(name, 114)).unwrap_or_default()));
                        }
                    }
                }
                let (typed, marker) = self.typed.split_once("empty=").unwrap_or((&self.typed, ""));
                if q.choices.is_empty() || q.claim.ends_with(".datum") {
                    fields.push(text(
                        "typed",
                        if q.claim.ends_with(".datum") {
                            tr("Ander peil of EPSG-code", "Other reference or EPSG code")
                        } else {
                            tr("Antwoord", "Answer")
                        },
                        typed.trim(),
                    ));
                }
                if questions::measurement(q, form) {
                    fields.push(text(
                        "marker",
                        tr("Dit getal betekent niet gemeten (optioneel)", "This number means not measured (optional)"),
                        marker,
                    ));
                }
                let assigned = q.seen.iter().filter(|e| e.at == "assigned").map(|e| e.says.as_str()).collect::<Vec<_>>().join(" · ");
                if !assigned.is_empty() {
                    fields.push(muted(format!("{}: {assigned}", tr("Al herkend", "Already recognised"))));
                }
            }
        } else {
            d = d.submit_label(add());
            let terms = personal::terms(form);
            if let Some(Control::Label { text, .. }) = drawing.last_mut() {
                text.push('\n');
                text.push_str(&terms);
            }
            let (summary, lost, unused) = questions::details(s);
            let all_shown = lost.len() <= LOST_AT_MOST && lost.iter().all(|line| meaning::in_short(line) == *line);
            let further = if all_shown { 0 } else { lost.len() + unused.len() };
            let listed = lost.iter().filter(|_| !all_shown).cloned().flat_map(in_parts);
            let omitted: Vec<String> = listed.chain(unused).collect();
            if self.omitted {
                fields.push(button("omitted", tr("Terug naar overzicht", "Back to summary")));
                facts(&mut fields, omitted, self.page);
            } else {
                fields.push(heading(tr("In de tekening", "In the drawing")));
                if let Some(pic) = s.sample.picture.as_ref().filter(|p| p.best.is_some()) {
                    let best = pic.best.unwrap();
                    fields.push(label("map", format!("{} · {}", pic.caption, compact(&self.name, 30))));
                    fields.push(text(
                        "resolution",
                        &format!("{} · {} {}", tr("Per pixel", "Per pixel"), tr("beste", "best"), picture::pitch(best)),
                        &self.resolution,
                    ));
                    fields.push(label("size", picture::size(site, &self.resolution, best)));
                }
                facts(&mut fields, summary, self.page);
                not_taken_over(&mut fields, &lost, &omitted, further);
            }
            if let Some(size) = s.to_fetch() {
                fields.push(Control::Checkbox {
                    id: "large".into(),
                    label: tr_format!("Voor het tekenen wordt {} opnieuw opgehaald. Toch doorgaan", "Drawing downloads {} again. Continue anyway", size),
                    default: false,
                });
            }
            let conflicts = personal::conflicting_units(form);
            if !conflicts.is_empty() {
                fields.push(Control::Checkbox {
                    id: "units".into(),
                    label: format!("{} {}", conflicts.join(" "), tr("Toch gebruiken", "Use these units anyway")),
                    default: false,
                });
            }
        }
        let drawing = Control::sized(ControlWidth::Fixed(280.), drawing);
        let notice = match form.questions.len() {
            0 => tr(
                "Door jou toegevoegd, niet door ons gecontroleerd. Na Ctrl+Z blijft de bron in Mijn bronnen.",
                "Added by you, not checked by us. After Ctrl+Z the source stays in My sources.",
            )
            .to_owned(),
            left => {
                let left = match left {
                    1 => tr("Nog 1 vraag.", "1 question left.").to_owned(),
                    _ => tr_format!("Nog {} vragen.", "{} questions left.", left),
                };
                format!("{left} {}", tr("Na Volgende kun je sluiten en later doorgaan.", "After Next you can close and continue later."))
            }
        };
        d.with_row(DialogRow::new(vec![drawing, half(fields)]).with_align_v(VerticalAlign::Top)).with_control(label("notice", notice))
    }
}
