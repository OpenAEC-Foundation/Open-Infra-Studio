use std::collections::HashMap;

use ocs_plugin_api::dialog::{ButtonStyle, DialogControl, PanelDef, TableColumnKind, TextStyle};

use super::review::{self, Group};
use super::{chosen, home, Panel, Part, CLASS, ID};
use crate::gis::routes;
use crate::lang::tr;
use crate::sources::detail::size;
use crate::sources::form::{Delivery, Subject};
use crate::sources::{meaning, points, store};

const CONFLICTS_SHOWN: usize = 20;

fn said(style: TextStyle, text: impl Into<String>) -> DialogControl {
    DialogControl::StyledText { text: text.into(), style, align_h: None }
}

fn heading(text: &str) -> DialogControl {
    said(TextStyle::Heading, text)
}

fn button(id: &str, label: &str, primary: bool) -> DialogControl {
    DialogControl::StyledButton { id: id.into(), label: label.into(), style: if primary { ButtonStyle::Primary } else { ButtonStyle::Normal }, action: None, align_h: None, width: None }
}

fn command_button(id: &str, label: &str, command: &str) -> DialogControl {
    DialogControl::StyledButton { id: id.into(), label: label.into(), style: ButtonStyle::Normal, action: Some(command.into()), align_h: None, width: None }
}

fn choice(id: &str, label: &str, options: Vec<String>, at: usize) -> DialogControl {
    let at = at.min(options.len().saturating_sub(1));
    DialogControl::Choice { id: id.into(), label: label.into(), options, default_index: at }
}

fn row(controls: Vec<DialogControl>) -> DialogControl {
    DialogControl::Row { controls, align_h: None, align_v: None }
}

#[derive(Default)]
struct Out {
    controls: Vec<DialogControl>,
    placeholders: HashMap<String, String>,
    tooltips: HashMap<String, String>,
    searchable: Vec<String>,
    disabled: Vec<String>,
    widths: HashMap<String, Vec<u16>>,
}

pub fn def(panel: &Panel) -> PanelDef {
    let mut out = Out::default();
    let empty = panel.present.is_empty();
    asked(panel, &mut out);
    if panel.review.is_some() {
        here(panel, &mut out);
        thing(panel, &mut out);
        views(panel, &mut out);
        home(panel, &mut out);
        return finished(out);
    }
    thing(panel, &mut out);
    if empty {
        home(panel, &mut out);
        here(panel, &mut out);
    } else {
        here(panel, &mut out);
        views(panel, &mut out);
        home(panel, &mut out);
    }
    finished(out)
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn preview(text: &str, room: usize) -> String {
    let line = on_one_line(text);
    if line.chars().count() <= room { line } else { format!("{}…", line.chars().take(room - 1).collect::<String>()) }
}

fn told_apart(name: &str, beside: &[String], room: usize) -> String {
    let letters: Vec<char> = name.chars().collect();
    let shared = |other: &String| letters.iter().zip(other.chars()).take_while(|(one, another)| **one == *another).count();
    let differs_at = beside.iter().filter(|other| *other != name).map(shared).max().unwrap_or(0);
    if letters.len() <= room || differs_at < room - 1 {
        return preview(name, room);
    }
    let differs_at = differs_at.min(letters.len() - 1);
    let most = room - 2;
    let word = letters[..differs_at].iter().rposition(|letter| !letter.is_alphanumeric()).map_or(0, |gap| gap + 1);
    let from = if differs_at - word < most - 1 { word } else { differs_at };
    let end = preview(&letters[from..].iter().collect::<String>(), most);
    let start: String = letters[..room - 1 - end.chars().count()].iter().collect();
    format!("{}…{end}", start.trim_end())
}

fn table(id: &str, headers: Vec<String>, rows: Vec<Vec<String>>, columns: Vec<TableColumnKind>) -> DialogControl {
    DialogControl::TypedTable { id: id.into(), label: None, headers, rows, allow_add: false, allow_delete: false, columns }
}

fn objects(n: usize) -> String {
    match n {
        1 => tr("1 object", "1 object").into(),
        n => format!("{n} {}", tr("objecten", "objects")),
    }
}

fn asked(panel: &Panel, out: &mut Out) {
    if panel.questions.is_empty() {
        busy(panel, out, Part::Asked);
        return;
    }
    let n: usize = panel.questions.iter().map(|q| q.things.len()).sum();
    out.controls.push(heading(&format!("{} {}", objects(n), tr("in de tekening veranderd", "changed in the drawing"))));
    for (at, q) in panel.questions.iter().enumerate() {
        out.controls.push(said(TextStyle::Warning, q.asks.clone()));
        let mut buttons: Vec<DialogControl> = q.answers.iter().map(|(code, word)| button(&format!("ask:{at}:{code}"), &capital(word), false)).collect();
        if q.question != "gone" {
            buttons.push(button(&format!("ask_show:{at}"), tr("Toon", "Show"), false));
        }
        out.controls.push(row(buttons));
    }
    out.controls.push(said(TextStyle::Muted, tr("Een antwoord geldt voor alle objecten van die vraag. Wat je open laat, blijft gewoon staan.", "An answer holds for all objects of that question. What you leave open simply stays.")));
    busy(panel, out, Part::Asked);
}

fn thing(panel: &Panel, out: &mut Out) {
    let Some(c) = &panel.chosen else {
        if panel.part == Part::Thing {
            busy(panel, out, Part::Thing);
        }
        return;
    };
    out.controls.push(heading(&c.title));
    if c.more > 0 {
        out.controls.push(said(TextStyle::Muted, format!("{} {}", c.more, tr("meer gekozen dan hier gelezen.", "more chosen than read here."))));
    }
    for q in &c.quality {
        out.controls.push(said(TextStyle::Muted, q.clone()));
    }
    if c.asked {
        out.controls.push(said(TextStyle::Warning, tr("Over dit object staat een vraag open; zie boven.", "A question about this object is open; see above.")));
    }
    for id in ["rows", "rows:source", "rows:unknown"] {
        let rows: Vec<_> = c.rows.iter().filter(|r| r.table() == id).collect();
        if rows.is_empty() {
            continue;
        }
        if id == "rows:source" {
            out.controls.push(said(TextStyle::Strong, tr("Andere gegevens uit de bron", "Other data from the source")));
        }
        if id == "rows:unknown" {
            let arrow = if panel.show_unknown { "▾" } else { "▸" };
            out.controls.push(button("rows:fold", &format!("{arrow} {} {}", rows.len(), tr("zonder waarde", "without a value")), false));
            if !panel.show_unknown {
                continue;
            }
        }
        let selected = chosen::row(panel).filter(|r| r.table() == id);
        let names: Vec<String> = rows.iter().map(|r| on_one_line(&r.name)).collect();
        let cells = rows.iter().zip(&names).map(|(r, name)| {
            let arrow = if selected.is_some_and(|s| s.property == r.property) { "▸ " } else { "" };
            let mark = if r.own { "* " } else { "" };
            let before = format!("{arrow}{mark}");
            let name = told_apart(name, &names, 16 - before.chars().count());
            vec![format!("{before}{name}"), preview(&r.value, 25)]
        }).collect();
        let headers = [tr("Eigenschap", "Property"), tr("Waarde", "Value")];
        out.widths.insert(id.into(), vec![2, 3]);
        out.controls.push(table(id, headers.map(str::to_string).to_vec(), cells, vec![TableColumnKind::ReadOnly; 2]));
        if let Some(r) = selected {
            let source = r.property.starts_with("source:");
            let value = if source && !r.detail.is_empty() { &r.detail } else { &r.value };
            out.controls.push(said(TextStyle::Strong, format!("{}: {value}", r.name)));
            let by = if source || r.detail.is_empty() { r.why.clone() } else if r.why != r.by { format!("{} · {}", r.detail, r.why) } else { r.detail.clone() };
            out.controls.push(said(TextStyle::Muted, by));
            if r.editable {
                if r.terms.is_empty() {
                    out.controls.push(DialogControl::Text { id: "value".into(), label: r.name.clone(), default: panel.typed.clone() });
                    if !r.unit.is_empty() {
                        out.placeholders.insert("value".into(), format!("{} {}", tr("in", "in"), r.unit));
                    }
                } else {
                    out.controls.push(choice("term", &r.name, r.terms.iter().map(|(_, w)| w.clone()).collect(), panel.term));
                }
                out.controls.push(row(vec![button("as_correction", tr("Als correctie", "As correction"), false), button("as_design", tr("Als ontwerp", "As design"), true)]));
                out.tooltips.insert("as_correction".into(), tr("Het bestaat al zo; de bron had het mis.", "It already is like this; the source was wrong.").into());
                out.tooltips.insert("as_design".into(), tr("Zo wordt het in het ontwerp.", "This is how it will be in the design.").into());
            }
            if r.own {
                out.controls.push(button("to_source", tr("Terug naar wat de bron zegt", "Back to what the source says"), false));
            }
        }
    }
    if c.rows.iter().any(|r| r.own) {
        out.controls.push(said(TextStyle::Muted, tr("* Gewijzigd in deze tekening", "* Changed in this drawing")));
    }
    if chosen::row(panel).is_none() {
        out.controls.push(said(TextStyle::Muted, tr("Kies een regel voor de hele waarde en de herkomst.", "Choose a row for the full value and its source.")));
    }
    busy(panel, out, Part::Thing);
    if !c.history.is_empty() {
        let shown = if panel.whole_history { c.history.len() } else { 3.min(c.history.len()) };
        out.controls.push(said(TextStyle::Strong, tr("Geschiedenis", "History")));
        for step in c.history.iter().take(shown) {
            if step.mine {
                let mut undo = button(&format!("back:{}", step.change), tr("Ongedaan", "Undo"), false);
                if let DialogControl::StyledButton { width, .. } = &mut undo {
                    *width = Some(70.0);
                }
                out.controls.push(row(vec![undo, said(TextStyle::Muted, step.line.clone())]));
                out.tooltips.insert(format!("back:{}", step.change), tr("Zet terug wat deze stap veranderde, als nieuwe stap.", "Puts back what this step changed, as a new step.").into());
            } else {
                out.controls.push(said(TextStyle::Muted, step.line.clone()));
            }
        }
        if c.history.len() > 3 {
            let label = if panel.whole_history { tr("Minder", "Less").to_string() } else { format!("{} ({})", tr("Alles tonen", "Show all"), c.history.len()) };
            out.controls.push(button("history", &label, false));
        }
    }
}

fn views(panel: &Panel, out: &mut Out) {
    out.controls.push(heading(tr("Maken", "Make")));
    out.controls.push(row(vec![
        command_button("section", tr("Doorsnede", "Section"), "GIS_THINGS_SECTION"),
        button("quantities", tr("Hoeveelheden", "Quantities"), false),
        command_button("issue", tr("Uitgeven", "Issue"), "GIS_ISSUE"),
    ]));
    out.tooltips.insert("section".into(), tr("Wijs twee punten aan; de doorsnede komt onder de kaart en volgt de tekening.", "Point at two points; the section goes below the map and follows the drawing.").into());
    out.tooltips.insert("quantities".into(), tr("Een staat van alles wat in de tekening staat, naast de kaart, en als CSV naast de tekening.", "A table of everything in the drawing, beside the map, and as CSV beside the drawing.").into());
    out.tooltips.insert("issue".into(), tr("De tekening uitgeven aan iemand, met bronvermelding en zo nodig IFC.", "Issue the drawing to someone, with attribution and IFC if needed.").into());
    if panel.busy.is_some() {
        out.disabled.push("quantities".into());
    }
    busy(panel, out, Part::Views);
}

fn review(panel: &Panel, r: &review::Review, out: &mut Out) {
    out.controls.push(said(TextStyle::Strong, format!("{} · {}", tr("Bij de bron", "At the source"), r.head())));
    for g in Group::ALL {
        let n = r.count(g);
        if n > 0 {
            out.controls.push(DialogControl::Checkbox { id: format!("review_group:{}", g as usize), label: format!("{} ({n})", g.word()), default: r.on[g as usize] });
        }
    }
    if r.confirmed > 0 {
        out.controls.push(DialogControl::Checkbox { id: "review_let_go".into(), label: format!("{} ({})", tr("Correcties loslaten die de bron nu zelf zegt", "Let go of corrections the source now says itself"), r.confirmed), default: r.let_go });
    }
    if !r.items.is_empty() {
        let options = vec![review::take_word().to_string(), review::leave_word().to_string()];
        let rows: Vec<Vec<String>> = r.items.iter().take(review::SHOWN).map(|i| vec![if r.taken(i) { review::take_word() } else { review::leave_word() }.to_string(), i.line.clone()]).collect();
        out.controls.push(table("review_items", vec![String::new(), tr("Wat er anders is", "What is different").into()], rows, vec![TableColumnKind::Choice { options }, TableColumnKind::ReadOnly]));
        out.widths.insert("review_items".into(), vec![80, 220]);
        match r.pointed.and_then(|i| r.items.get(i)) {
            Some(item) => out.controls.push(said(TextStyle::Normal, item.line.clone())),
            None => out.controls.push(said(TextStyle::Muted, tr("Wijs een regel aan om het object in de tekening te zien.", "Point at a line to see the object in the drawing."))),
        }
        if r.items.len() > review::SHOWN {
            out.controls.push(said(TextStyle::Muted, format!("… {} {}", r.items.len() - review::SHOWN, tr("meer; die volgen het vinkje van hun groep.", "more; they follow their group's tick."))));
        }
    }
    if !r.conflicts.is_empty() {
        out.controls.push(said(TextStyle::Strong, tr("Jij en de bron zeggen iets anders; wat houd je?", "You and the source say something else; what do you keep?")));
        let mut last = "";
        for (at, c) in r.conflicts.iter().enumerate().take(CONFLICTS_SHOWN) {
            if c.thing_name != last {
                out.controls.push(said(TextStyle::Normal, c.thing_name.clone()));
                last = &c.thing_name;
            }
            out.controls.push(choice(&format!("conflict:{at}"), &c.property_name, review::sides(c), usize::from(c.source_wins)));
        }
        if r.conflicts.len() > CONFLICTS_SHOWN {
            out.controls.push(said(TextStyle::Muted, format!("… {} {}", r.conflicts.len() - CONFLICTS_SHOWN, tr("meer; daar blijft jouw waarde staan.", "more; there your value stays."))));
        }
    }
    for note in &r.notes {
        out.controls.push(said(TextStyle::Muted, note.clone()));
    }
    out.controls.push(row(vec![button("review_take", tr("Overnemen", "Take over"), true), button("review_close", tr("Niet nu", "Not now"), false)]));
    if panel.busy.is_some() || !r.takes_any() {
        out.disabled.push("review_take".into());
    }
}

fn finished(out: Out) -> PanelDef {
    let mut def = PanelDef::new(ID, tr("Objecten", "Objects"));
    def.controls = out.controls;
    def.width = Some(320.0);
    def.placeholders = out.placeholders;
    def.tooltips = out.tooltips;
    def.searchable = out.searchable;
    def.disabled = out.disabled;
    def.column_widths = out.widths;
    def
}

fn when(time: &str) -> String {
    crate::things::moment::local(time).map_or_else(|| time.to_owned(), |t| chosen::at(t.naive_local()))
}

fn busy(panel: &Panel, out: &mut Out, part: Part) {
    if panel.part != part {
        return;
    }
    if let Some(busy) = &panel.busy {
        out.controls.push(said(TextStyle::Muted, format!("⏳ {busy}")));
        if !panel.writing {
            out.controls.push(button("cancel", tr("Stoppen", "Stop"), false));
        }
    }
    if let Some((style, message)) = &panel.message {
        out.controls.push(said(*style, message.clone()));
    }
}

fn subject_name(subject: Subject) -> &'static str {
    match subject {
        Subject::Buildings => tr("Gebouwen", "Buildings"),
        Subject::Parcels => tr("Percelen", "Parcels"),
        Subject::Roads => tr("Wegen", "Roads"),
        Subject::Water => tr("Water", "Water"),
        Subject::Rail => tr("Spoor", "Rail"),
        Subject::Utilities => tr("Kabels en leidingen", "Utilities"),
        Subject::Vegetation => tr("Groen en bomen", "Vegetation and trees"),
        Subject::Height => tr("Hoogte", "Height"),
        Subject::Aerial => tr("Luchtfoto", "Aerial imagery"),
        Subject::Basemap => tr("Achtergrondkaart", "Base map"),
        Subject::Subsurface => tr("Ondergrond", "Subsurface"),
        Subject::Survey => tr("Inmeting", "Survey"),
        Subject::Zoning => tr("Bestemmingen", "Zoning"),
        Subject::Protected => tr("Beschermd", "Protected"),
        Subject::Admin => tr("Bestuurlijke grenzen", "Administrative boundaries"),
        Subject::Structures => tr("Kunstwerken", "Structures"),
        Subject::Landcover => tr("Bodemgebruik", "Land cover"),
    }
}

pub fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn filters(panel: &Panel, out: &mut Out) {
    out.controls.push(DialogControl::Text { id: "find".into(), label: tr("Zoeken", "Search").into(), default: panel.find.clone() });
    out.placeholders.insert("find".into(), tr("naam, leverancier of plaats", "name, supplier or place").into());
    let subjects = home::subjects(panel);
    if subjects.len() > 1 {
        let mut options = vec![tr("Alle onderwerpen", "All subjects").to_owned()];
        options.extend(subjects.iter().map(|s| subject_name(*s).to_owned()));
        out.controls.push(choice("subject", tr("Onderwerp", "Subject"), options, panel.subject));
    }
    if panel.site.is_some() {
        let options = vec![tr("Bij de projectlocatie", "At the project location").to_owned(), tr("Overal", "Anywhere").to_owned()];
        out.controls.push(choice("where", tr("Plaats", "Place"), options, panel.covering));
        out.tooltips.insert("where".into(), tr("Alleen bronnen waarvan het gebied de projectlocatie raakt.", "Only sources whose area touches the project location.").into());
    }
}

fn home(panel: &Panel, out: &mut Out) {
    let busy_now = panel.busy.is_some();
    let mine = &panel.mine;
    let shown = home::shown(panel);
    let kept = home::chosen(panel);
    let first = panel.present.is_empty();
    out.controls.push(heading(tr("Uit een bron plaatsen", "Place from a source")));
    if first {
        out.controls.push(said(TextStyle::Muted, tr(
            "Kies een bron en zet hem in de tekening. Elk object krijgt mee wat de leverancier erover zegt; wat hij niet aantoonbaar zegt, blijft onbekend.",
            "Choose a source and put it in the drawing. Each object takes along what the supplier says about it; what it does not demonstrably say stays unknown.")));
    }
    for supplier in store::asked_for_keys() {
        let refused = store::key_was_refused_at(&supplier);
        out.controls.push(said(TextStyle::Warning, format!("{supplier} {}", if refused { tr("weigert de bewaarde sleutel. Controleer hem bij de leverancier en vul hem hier opnieuw in.", "refuses the saved key. Check it with the supplier and enter it here again.") } else { tr("vraagt een sleutel. Je krijgt hem bij de leverancier. Hij blijft op deze computer, alleen voor jou leesbaar.", "asks for a key. You get it from the supplier. It stays on this computer, readable only by you.") })));
        out.controls.push(DialogControl::Password { id: format!("key:{supplier}"), label: tr("Sleutel", "Key").into(), default: String::new() });
        out.controls.push(button(&format!("key_save:{supplier}"), tr("Sleutel bewaren", "Keep the key"), true));
    }
    for asked in routes::waiting_for_a_yes() {
        out.controls.push(said(TextStyle::Warning, asked.says()));
        out.controls.push(button(&asked.button(routes::ALLOWS), &format!("{} {}", tr("Lezen toestaan van", "Allow reading from"), asked.host), true));
        out.controls.push(button(&asked.button(routes::REFUSES), tr("Niet toestaan", "Do not allow"), true));
    }
    if mine.len() > 1 {
        filters(panel, out);
    }
    let mut options = vec![match shown.len() {
        0 => tr("— geen bron past bij het zoeken —", "— no source fits the search —").to_owned(),
        _ => tr("— kies een bron —", "— choose a source —").to_owned(),
    }];
    options.extend(shown.iter().map(|&i| &mine[i]).map(|k| if k.finished() { format!("{}{}", k.name, if k.own { tr(" (eigen bron)", " (your own)") } else { "" }) } else { format!("{} ({})", k.name, tr("nog niet af", "not finished")) }));
    out.controls.push(choice("mine", tr("Bron", "Source"), options, panel.picked));
    if let Some(kept) = kept.as_ref() {
        let about: Vec<String> = [kept.subject.map(|s| subject_name(s).to_owned()), (!kept.provider.is_empty()).then(|| kept.provider.clone())].into_iter().flatten().collect();
        if !about.is_empty() {
            out.controls.push(said(TextStyle::Muted, about.join(" · ")));
        }
        if !kept.reads_from.is_empty() {
            out.controls.push(said(TextStyle::Muted, format!("{} {}", tr("Leest van:", "Reads from:"), kept.reads_from.join(", "))));
        }
        if let Some(note) = &kept.note {
            out.controls.push(said(TextStyle::Warning, note.clone()));
        }
        if let Some(terms) = &kept.terms {
            out.controls.push(said(TextStyle::Warning, terms.clone()));
        }
        let saved_key = kept.key.is_some().then(|| store::own_key(&kept.id)).filter(|k| !matches!(k, store::SavedKey::Released(_)));
        if let Some(why) = &kept.unfinished {
            out.controls.push(said(TextStyle::Warning, format!("{} {why}", tr("Deze bron is nog niet te plaatsen.", "This source cannot be placed yet."))));
        } else if let Some(saved_key) = &saved_key {
            if *saved_key == store::SavedKey::ForOtherAddresses {
                out.controls.push(said(TextStyle::Warning, tr("Je bewaarde een sleutel voor een deel van de adressen van deze bron, niet voor alle. Typ hem opnieuw.", "You saved a key for some of the addresses of this source, not for all. Type it again.")));
            }
            out.controls.push(said(TextStyle::Warning, format!("{} «{}». {}", tr("De leverancier vraagt een sleutel:", "The supplier asks for a key:"), kept.key.clone().unwrap_or_default(), tr("Je krijgt hem bij de leverancier. Hij blijft op deze computer en komt niet in het formulier.", "You get it from the supplier. It stays on this computer and does not go into the form."))));
            out.controls.push(DialogControl::Password { id: format!("key:{}", kept.id), label: tr("Sleutel", "Key").into(), default: String::new() });
            out.controls.push(button(&format!("key_save:{}", kept.id), tr("Sleutel bewaren", "Keep the key"), true));
        } else {
            let options: Vec<String> = (0..home::areas(panel)).map(|i| capital(home::area_name(i))).collect();
            out.controls.push(choice("area", tr("Gebied", "Area"), options, panel.area));
            if !panel.view_known {
                out.tooltips.insert("area".into(), tr("Wat in beeld is, kan pas gekozen worden als Open CAD Studio de tekening getoond heeft.", "What is in view can be chosen only once Open CAD Studio has shown the drawing.").into());
            }
            if kept.delivery != Delivery::Objects {
                let (label, tip) = match kept.delivery {
                    Delivery::Points => (tr("Puntafstand (m)", "Point spacing (m)"), tr("Typ elk getal; 0 is alle punten. Leeg: passend bij het gebied.", "Type any number; 0 is all points. Empty: to suit the area.")),
                    _ if home::in_centimetres(kept) => (tr("Fijnheid (cm per pixel)", "Detail (cm per pixel)"), tr("Typ elk getal. Leeg: passend bij de bron en het gebied.", "Type any number. Empty: to suit the source and the area.")),
                    _ => (tr("Fijnheid (m per cel)", "Detail (m per cell)"), tr("Typ elk getal. Leeg: passend bij de bron en het gebied.", "Type any number. Empty: to suit the source and the area.")),
                };
                out.controls.push(DialogControl::Text { id: "resolution".into(), label: label.into(), default: panel.resolution.clone() });
                out.tooltips.insert("resolution".into(), tip.into());
                let all = (kept.delivery == Delivery::Points).then(|| button("resolution_all", tr("Alle punten", "All points"), false));
                let finest = panel.detail.and_then(|d| d.finest).map(|finest| button("resolution_finest", &format!("{}: {}", tr("Zo fijn als de bron", "As fine as the source"), size(finest)), false));
                out.controls.push(row(finest.into_iter().chain(all).chain([button("resolution_to_suit", tr("Passend bij het gebied", "To suit the area"), false)]).collect()));
            }
            if kept.delivery == Delivery::Image && kept.subject != Some(Subject::Aerial) {
                out.controls.push(DialogControl::Checkbox { id: "legend".into(), label: tr("Legenda van de leverancier ernaast", "The supplier's legend beside it").into(), default: panel.legend });
            }
            if kept.delivery == Delivery::Points {
                for class in kept.classes.iter().filter_map(|term| points::class(term)) {
                    let id = format!("{CLASS}{}", class.term);
                    out.tooltips.extend(class.explained().map(|says| (id.clone(), says.into())));
                    out.controls.push(DialogControl::Checkbox { id, label: class.name().into(), default: home::takes_class(panel, class.term) });
                }
                let mut colours = vec![tr("Passend bij de bron", "To suit the source"), tr("Naar soort", "By kind"), tr("Naar hoogte", "By height")];
                colours.extend((!panel.detail.is_some_and(|detail| detail.lacks_colours)).then(|| tr("Echte kleuren", "Real colours")));
                let chosen = Some(panel.colour).filter(|at| *at < colours.len()).unwrap_or_default();
                out.controls.push(choice("colour", tr("Kleur", "Colour"), colours.into_iter().map(String::from).collect(), chosen));
            }
            if let Some((style, line)) = &panel.counted {
                out.controls.push(said(*style, line.clone()));
            }
            let detail = panel.detail.filter(|_| kept.delivery != Delivery::Objects);
            let is_much = detail.is_some_and(|d| d.lighter.is_some() || d.fetches_much);
            match detail {
                Some(detail) if detail.most_here.is_some() && !home::leaves_kinds_out(panel) => {}
                Some(detail) if is_much => out.controls.push(button("place_large", &detail.fetching_it_all(), true)),
                _ => out.controls.push(button("place", tr("In de tekening zetten", "Place in the drawing"), true)),
            }
            if let Some((detail, lighter)) = detail.and_then(|d| Some((d, d.lighter?))) {
                out.controls.push(button("resolution_lighter", &format!("{} {}", tr("Liever lichter, op", "Rather lighter, at"), detail.called(lighter)), false));
            }
            if busy_now {
                out.disabled.extend(["place", "place_large"].map(String::from));
            }
        }
        busy(panel, out, Part::Home);
        match &panel.asking {
            Some(home::Asking::Incomplete(lines)) => {
                for line in lines {
                    out.controls.push(said(TextStyle::Warning, line.clone()));
                }
                out.controls.push(said(TextStyle::Warning, tr("De levering is onvolledig. Toch plaatsen? Wat er staat, blijft gemarkeerd als onvolledig.", "The delivery is incomplete. Place it anyway? What is placed stays marked as incomplete.")));
                out.controls.push(row(vec![button("place_anyway", tr("Toch plaatsen", "Place anyway"), false), button("place_not", tr("Niet plaatsen", "Do not place"), false)]));
            }
            Some(home::Asking::Large(how_large)) => {
                out.controls.push(said(TextStyle::Warning, how_large.clone()));
                out.controls.push(row(vec![button("place_large", tr("Toch ophalen", "Fetch it anyway"), false), button("ask_no", tr("Niet ophalen", "Do not fetch"), false)]));
            }
            Some(home::Asking::Delete) => {
                out.controls.push(said(TextStyle::Warning, format!("«{}» {}", kept.name, tr("uit je eigen bronnen verwijderen? Wat al in tekeningen staat, blijft staan.", "delete from your own sources? What already stands in drawings stays."))));
                out.controls.push(row(vec![button("delete_yes", tr("Ja, verwijderen", "Yes, delete"), false), button("ask_no", tr("Nee", "No"), false)]));
            }
            _ => {}
        }
        for (style, line) in &panel.outcome {
            out.controls.push(said(*style, line.clone()));
        }
        if kept.finished() && kept.key.is_some() && saved_key.is_none() {
            out.controls.push(row(vec![
                DialogControl::Password { id: format!("key:{}", kept.id), label: tr("Andere sleutel", "Another key").into(), default: String::new() },
                button(&format!("key_save:{}", kept.id), tr("Sleutel vervangen", "Replace the key"), false),
            ]));
        }
        if kept.own {
            out.controls.push(button("delete", tr("Uit eigen bronnen verwijderen", "Delete from own sources"), false));
            if busy_now {
                out.disabled.push("delete".into());
            }
        }
    } else {
        busy(panel, out, Part::Home);
    }
}

fn here(panel: &Panel, out: &mut Out) {
    let busy_now = panel.busy.is_some();
    let present = &panel.present;
    if present.is_empty() {
        busy(panel, out, Part::Here);
        return;
    }
    out.controls.push(heading(&format!("{} ({})", tr("Bronnen in de tekening", "Sources in the drawing"), present.len())));
    let mut options = vec![tr("— kies —", "— choose —").to_owned()];
    options.extend(present.iter().map(|p| format!("{} · {}", p.name, p.count)));
    out.controls.push(choice("here", tr("Bron", "Source"), options, panel.present_picked));
    if present.len() > 8 {
        out.searchable.push("here".into());
    }
    let Some(p) = panel.present_picked.checked_sub(1).and_then(|i| present.get(i)) else { return };
    let placed = p.when.as_deref().map(when).map_or_else(String::new, |w| format!(" · {} {w}", tr("geleverd", "delivered")));
    out.controls.push(said(TextStyle::Normal, format!("{} {}{placed}", p.count, tr("objecten", "objects"))));
    if !p.added.is_empty() {
        let updated = if p.updated.is_empty() { String::new() } else { format!(" {} {}.", tr("Bijgewerkt op", "Updated"), chosen::date_text(&p.updated)) };
        out.controls.push(said(TextStyle::Muted, format!("{}{updated}", p.added)));
    }
    if !p.attribution.is_empty() {
        let whose = if p.reads_from.is_empty() { tr("Bron:", "Source:") } else { tr("Volgens het formulier:", "According to the form:") };
        out.controls.push(said(TextStyle::Muted, format!("{whose} {}", p.attribution)));
    }
    if !p.reads_from.is_empty() {
        out.controls.push(said(TextStyle::Warning, format!("{} {}", tr("Gegevens komen van:", "Data comes from:"), p.reads_from.join(", "))));
    }
    if p.incomplete > 0 {
        out.controls.push(said(TextStyle::Warning, format!("{} ({} {} {})", tr("Onvolledig geleverd", "Delivered incomplete"), p.incomplete, tr("van", "of"), p.deliveries.len())));
    }
    for (time, lines) in p.left_out.iter().rev() {
        out.controls.push(said(TextStyle::Strong, format!("{} {}", tr("Niet overgenomen bij het ophalen op", "Not taken over when fetched on"), when(time))));
        out.controls.extend(lines.iter().map(|line| said(TextStyle::Warning, if panel.all_left_out { line.clone() } else { meaning::in_short(line) })));
    }
    if p.left_out.values().flatten().any(|line| meaning::in_short(line) != *line) {
        out.controls.push(button("left_out", if panel.all_left_out { tr("Minder", "Less") } else { tr("Alles tonen", "Show all") }, false));
    }
    if let Some(home::Asking::Remove) = &panel.asking {
        out.controls.push(said(TextStyle::Warning, format!("{} {} «{}» {}", p.count, tr("objecten van", "objects from"), p.name, tr("weghalen? Ongedaan maken zet ze terug.", "remove? Undo puts them back."))));
        if !p.changed.is_empty() {
            let named: Vec<&str> = p.changed.iter().take(5).map(String::as_str).collect();
            let more = p.changed.len().saturating_sub(5);
            let rest = if more > 0 { format!(" {} {more} {}", tr("en", "and"), tr("meer", "more")) } else { String::new() };
            out.controls.push(said(TextStyle::Danger, format!("{} {}{rest}.", tr("Ook wat je eraan veranderd hebt, gaat mee:", "What you changed in them goes too:"), named.join(", "))));
        }
        out.controls.push(row(vec![button("remove_yes", tr("Ja, weghalen", "Yes, remove"), false), button("ask_no", tr("Nee", "No"), false)]));
    }
    out.controls.push(row(vec![
        button("update", tr("Bijwerken", "Update"), true),
        button("zoom", tr("Inzoomen", "Zoom to it"), false),
        button("remove", tr("Weghalen", "Remove"), false),
    ]));
    out.tooltips.insert("update".into(), tr("Kijk wat de bron nu anders zegt; je kiest daarna wat je overneemt.", "See what the source says differently now; then choose what to take over.").into());
    out.tooltips.insert("remove".into(), tr("Alle objecten van deze bron uit de tekening halen.", "Take all objects of this source out of the drawing.").into());
    if busy_now {
        out.disabled.push("remove".into());
        out.disabled.push("update".into());
    }
    busy(panel, out, Part::Here);
    if let Some(r) = panel.review.as_ref().filter(|r| r.form == p.form) {
        review(panel, r, out);
    }
}

