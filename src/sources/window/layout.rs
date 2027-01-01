use super::*;

fn facts(fields: &mut Vec<Control>, all: Vec<String>, page: usize, omitted: usize) {
    let mut pages = vec![Vec::<String>::new()];
    let mut used = 0;
    for line in all {
        let mut rest = line.as_str();
        loop {
            let at = rest.char_indices().nth(240).map_or(rest.len(), |(i, _)| i);
            let length = rest[..at].chars().count().div_ceil(48).max(1);
            if used + length > 11 {
                pages.push(vec![]);
                used = 0;
            }
            pages.last_mut().unwrap().push(rest[..at].to_owned());
            used += length;
            rest = &rest[at..];
            if rest.is_empty() {
                break;
            }
        }
    }
    let page = page.min(pages.len() - 1);
    fields.push(label("details", pages[page].join("\n")));
    let mut controls = vec![];
    if pages.len() > 1 {
        if page > 0 {
            controls.push(button("less", tr("Vorige", "Previous")));
        }
        controls.push(label("page", format!("{} / {}", page + 1, pages.len())));
        if page + 1 < pages.len() {
            controls.push(button("more", tr("Meer", "More")));
        }
    }
    if omitted > 2 {
        controls.push(button("omitted", &format!("{} ({omitted})", tr("Niet gebruikt", "Not used"))));
    }
    if !controls.is_empty() {
        fields.push(Control::row(controls));
    }
}

fn initial_size(mut dialog: DialogDef) -> DialogDef {
    let controls = std::mem::take(&mut dialog.rows).into_iter().flat_map(|row| row.controls).collect();
    let height = Control::sized(ControlWidth::Fixed(1.), vec![Control::Sketch { id: "frame".into(), width: 1., height: 366., items: Vec::new() }]);
    dialog.with_row(DialogRow::new(vec![half(controls), height]).with_align_v(VerticalAlign::Top))
}

fn dialog() -> DialogDef {
    DialogDef::new(title())
        .width(630.)
        .searchable("kind")
        .searchable("resume")
        .submit_label(tr("Volgende", "Next"))
        .cancel_label(tr("Sluiten", "Close"))
        .validate_on_submit(true)
}

impl Window {
    pub(super) fn layout(&self) -> DialogDef {
        let d = dialog();
        if let Some(why) = &self.failure {
            return initial_size(
                d.submit_label(tr("Terug", "Back"))
                    .with_control(heading(tr("Controleer deze bron", "Check this source")))
                    .with_control(label("reason", why)),
            );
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
            return initial_size(
                d.with_control(button("back", tr("Terug", "Back")))
                    .with_control(project(site))
                    .with_control(label("notice", tr("We bekijken de bron…", "Reading the source…")))
                    .with_control(Control::Sketch { id: "site".into(), width: 272., height: 202., items: vec![] })
                    .hidden("site"),
            );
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
            .with_control(Control::Choice {
                id: "kind".into(),
                label: tr("Wat wil je tekenen?", "What do you want to draw?").into(),
                options: self.kinds.iter().map(|(_, label)| label.clone()).collect(),
                default_index: self.input.kind,
            });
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
        initial_size(d.with_control(project(site)).with_control(label("notice", notice)).with_control(label(
            "hint",
            tr(
                "Kies bij een bestand met objecten de soort, bijvoorbeeld perceel of rioolput.",
                "For a file of objects, choose the type, such as parcels or manholes.",
            ),
        )))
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
                fields.push(label("ask", &q.ask));
                let assigned = q.seen.iter().filter(|e| e.at == "assigned").map(|e| e.says.as_str()).collect::<Vec<_>>().join(" · ");
                if !assigned.is_empty() {
                    fields.push(label("assigned", assigned));
                }
                if let Some(help) = questions::help(q, form) {
                    fields.push(Control::StyledText { text: help.into(), style: TextStyle::Muted, align_h: None });
                }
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
                                fields.push(Control::StyledText { text: example, style: TextStyle::Muted, align_h: None });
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
            }
        } else {
            d = d.submit_label(add());
            let terms = personal::terms(form);
            if let Some(Control::Label { text, .. }) = drawing.last_mut() {
                text.push('\n');
                text.push_str(&terms);
            }
            let (summary, omitted) = questions::details(s);
            if self.omitted {
                fields.push(button("omitted", tr("Terug naar overzicht", "Back to summary")));
                facts(&mut fields, omitted, self.page, 0);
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
                let mut summary: Vec<String> = s.sample.left_out.iter().cloned().chain(summary).collect();
                if !omitted.is_empty() && omitted.len() <= 2 {
                    summary.push(format!("{} · {}", tr("Niet gebruikt", "Not used"), omitted.join(", ")));
                }
                facts(&mut fields, summary, self.page, omitted.len());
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
        d.with_row(DialogRow::new(vec![half(drawing), half(fields)]).with_align_v(VerticalAlign::Top)).with_control(label(
            "notice",
            if form.questions.is_empty() {
                tr(
                    "Door jou toegevoegd, niet door ons gecontroleerd. Na Ctrl+Z blijft de bron in Mijn bronnen.",
                    "Added by you, not checked by us. After Ctrl+Z the source stays in My sources.",
                )
            } else {
                tr("Na Volgende kun je sluiten en later doorgaan.", "After Next you can close and continue later.")
            },
        ))
    }
}
