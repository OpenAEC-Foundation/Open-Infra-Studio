use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ocs_plugin_api::dialog::{ButtonStyle, ControlWidth, DialogActionResponse as Action, DialogControl as Control, DialogDef, DialogEvent, DialogResponse, DialogValue as Value, TextStyle, VerticalAlign};
use ocs_plugin_api::host::{codec::Handle, CommandStep, HostApi, InteractiveCommand};
use ocs_plugin_api::ipc::protocol::PluginRequest;
use open_infra::{bridge, civiel::{api, grading::number, levering::Choice, puntenwolk::{ClassCounts, Invoer, Klassen, Samples, Terrain, TinVraag, fmt}, terrein, CivielOptions, Ctx}, gis::{crs, pointcloud::AskedEdition, rasterbestand}, lang::{grouped, tr}};

type Values = HashMap<String, Value>;

pub fn title() -> &'static str { tr("Terrein uit puntenwolk", "Terrain from point cloud") }
fn cancel() -> &'static str { tr("Annuleren", "Cancel") }
fn heading(text: &str) -> Control { Control::StyledText { text: text.into(), style: TextStyle::Heading, align_h: None } }
fn label(id: &str, text: &str) -> Control { Control::Label { id: id.into(), text: text.into(), align_h: None } }
fn field(id: &str, label: &str, default: String) -> Control { Control::Text { id: id.into(), label: label.into(), default } }
fn button(id: &str, label: &str) -> Control { Control::Button { id: id.into(), label: label.into(), action: None, align_h: None, width: None } }
fn choice(id: &str, label: &str, options: Vec<String>, default_index: usize) -> Control {
    Control::Choice { id: id.into(), label: label.into(), options, default_index }
}
fn row(controls: Vec<Control>) -> Control { Control::Row { controls, align_h: None, align_v: Some(VerticalAlign::Top) } }
fn share(n: u16, control: Control) -> Control { Control::sized(ControlWidth::Fill(n), vec![control]) }
fn text<'a>(values: &'a Values, id: &str) -> &'a str {
    match values.get(id) {
        Some(Value::Text(s) | Value::FilePath(s)) => s.trim(),
        _ => "",
    }
}
fn index(values: &Values, id: &str) -> usize {
    match values.get(id) { Some(Value::Choice { index, .. }) => *index, _ => 0 }
}
fn selected(index: usize) -> Value { Value::Choice { index, text: String::new() } }
fn update(id: &str, value: Value) -> Action { Action::UpdateValues(Values::from([(id.into(), value)])) }

pub fn contours(host: &mut dyn HostApi, opt: CivielOptions) -> Result<(), String> {
    let choices = terrein::contour_choices()?;
    bridge::start_interactive(host, Box::new(Contours { opt, choices }));
    Ok(())
}

struct Contours {
    opt: CivielOptions,
    choices: Vec<(String, Vec<Handle>)>,
}

impl InteractiveCommand for Contours {
    fn prompt(&self) -> String { tr("Hoogtelijnen", "Contours").into() }
    fn on_point(&mut self, _: [f64; 3]) -> CommandStep { CommandStep::Done }

    fn modal_dialog(&self) -> Option<DialogDef> {
        Some(DialogDef::new(self.prompt()).width(500.0).validate_on_submit(true)
            .with_control(heading(&self.prompt()))
            .with_control(choice("terrain", tr("Terrein", "Terrain"), self.choices.iter().map(|(name, _)| name.clone()).collect(), 0))
            .with_control(row(vec![
                share(1, field("minor", tr("Interval (m)", "Contour interval (m)"), fmt(self.opt.interval))),
                share(1, field("major", tr("Hoofdinterval (m)", "Major interval (m)"), fmt(self.opt.interval * self.opt.major_every as f64))),
            ]))
            .with_control(label("hint", tr("Het hoofdinterval is een veelvoud van het interval.", "The major interval is a multiple of the contour interval.")))
            .submit_label(tr("Hoogtelijnen tekenen", "Draw contours")).cancel_label(cancel()))
    }

    fn on_dialog_action(&mut self, event: DialogEvent) -> Action {
        let v = &event.current_values;
        let minor = number(text(v, "minor")).unwrap_or_default();
        let major = number(text(v, "major")).unwrap_or_default();
        let every = major / minor;
        if !(minor >= 0.01 && every >= 1.0 && every <= u32::MAX as f64 && (every - every.round()).abs() < 1e-8) {
            return update("hint", Value::Text(tr("Kies minstens 0,01 m en een veelvoud, bijvoorbeeld 1 en 5 m.", "Choose at least 0.01 m and a whole multiple, for example 1 and 5 m.").into()));
        }
        self.opt.interval = minor;
        self.opt.major_every = every.round() as u32;
        if event.action == "submit" { return Action::Submit; }
        update("hint", Value::Text(format!("{} {} m", tr("Hoofdlijn om de", "Major contour every"), fmt(major))))
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        if let DialogResponse::Submitted(values) = response {
            let handles = self.choices[index(&values, "terrain")].1.clone();
            let opt = self.opt.clone();
            super::job_after_pick(tr("Hoogtelijnen", "Contours"), move |progress| {
                bridge::with_selection_at_the_start(Some(handles), || terrein::contours(&opt, terrein::Surface::Auto, progress))
            });
        }
        CommandStep::Done
    }
}

#[derive(Clone, PartialEq)]
enum Area {
    Whole,
    Selected(Handle),
    Rectangle([[f64; 2]; 2]),
    Several,
}

impl Area {
    fn choices(&self, file: bool) -> Vec<String> {
        let mut options = vec![if file { tr("Hele bestand", "Whole file") } else { tr("Projectgebied", "Project area") }.into()];
        match self {
            Self::Selected(h) => options.push(format!("{} {:X}", tr("Omtrek", "Outline"), u64::from(*h))),
            Self::Rectangle(_) => options.push(tr("Gekozen rechthoek", "Picked rectangle").into()),
            Self::Several => options.push(tr("Meerdere objecten", "Multiple objects").into()),
            Self::Whole => {}
        }
        options.push(tr("Rechthoek kiezen…", "Pick rectangle…").into());
        options
    }
}

#[derive(Clone)]
struct Form {
    fields: Values,
    automatic_gap: bool,
    file: bool,
    area: Area,
    classes: Klassen,
}

const EXTRA: [&str; 4] = ["gap", "max", "slope", "window"];

fn defaults() -> Values {
    let v = TinVraag::default();
    [("cell", v.cel), ("tol", v.tol), ("gap", TinVraag::MIN_GAP), ("slope", v.smrf.slope), ("window", v.smrf.window), ("max", v.max_driehoeken as f64)]
        .into_iter().map(|(id, n)| (id.into(), Value::Text(if id == "max" { grouped(n, 0) } else { fmt(n) }))).collect()
}

fn maximum(value: &str) -> Option<usize> {
    let mut groups = value.split(['.', ',', ' ', '\u{202f}']);
    let mut digits = groups.next()?.to_owned();
    if digits.is_empty() || (digits.len() > 3 && digits.len() != value.len()) { return None; }
    for g in groups {
        if g.len() != 3 { return None; }
        digits.push_str(g);
    }
    digits.parse().ok().filter(|n| (1000..=2_000_000).contains(n))
}

impl Form {
    fn advanced(&self) -> bool { self.fields.get("more") == Some(&Value::Bool(true)) }

    fn dialog(&self) -> DialogDef {
        let mut d = DialogDef::new(title()).width(680.0).submit_label(cancel()).cancel_label("")
            .with_control(heading(title())).disabled("waiting").hidden("create");
        let v = &self.fields;
        let source = if self.file {
            let kind = super::file_of("CIV_POINT_CLOUD_FILE").unwrap();
            row(vec![
                share(3, Control::FilePicker { id: "file".into(), label: tr("Puntenwolk", "Point cloud").into(), default_path: text(v, "file").into(),
                    filter_name: kind.kind.into(), extensions: kind.extensions.iter().map(|s| s.to_string()).collect(), save: false }),
                share(2, field("crs", tr("Coördinatenstelsel", "Coordinate system"), text(v, "crs").into())),
            ])
        } else {
            choice("edition", tr("Editie", "Edition"), AskedEdition::ALL.map(|edition| edition.label().into()).into(), index(v, "edition"))
        };
        let list = |id: &str| share(1, Control::ListBox { id: id.into(), label: String::new(), options: vec![], default_selected: vec![], multi_select: true, height: Some(84.0) });
        let options = self.area.choices(self.file);
        let selected = index(v, "area");
        d = d.with_control(source)
            .with_control(label("system", " "))
            .with_control(heading(tr("Punten", "Points")))
            .with_control(Control::RadioGroup { id: "mode".into(), label: String::new(), horizontal: true,
                options: vec![tr("Klassen uit het bestand", "Classes from the file").into(), tr("Maaiveld bepalen uit de laagste punten", "Estimate ground from the lowest points").into()],
                default_index: index(v, "mode") })
            .disabled("mode")
            .with_control(label("why", " "))
            .with_control(row(vec![list("left"), list("right")]))
            .with_control(Control::Row {
                controls: vec![Control::sized(ControlWidth::Fixed(160.0), vec![choice("area", tr("Begrenzing", "Boundary"), options, selected)]),
                    button("pick", tr("In tekening kiezen…", "Pick in drawing…"))],
                align_v: Some(VerticalAlign::Bottom), align_h: None,
            })
            .with_control(heading(tr("Nauwkeurigheid", "Accuracy")));
        let input = |id, name| share(1, field(id, name, text(v, id).into()));
        let create = tr("Terrein maken", "Create terrain");
        if self.advanced() {
            d = d.hidden("detail").hidden("total");
        } else {
            for id in EXTRA { d = d.hidden(id); }
        }
        d.with_control(row(vec![
            input("tol", tr("Maximaal hoogteverschil (m)", "Maximum height difference (m)")),
            input("cell", tr("Celgrootte (m)", "Cell size (m)")),
        ]))
        .with_control(label("detail", tr("Het hoogteverschil geldt voor één meetpunt per cel.", "The height difference applies to one measured point per cell.")))
        .with_control(row(vec![
            input("gap", tr("Maximale opening (m)", "Maximum gap (m)")),
            input("max", tr("Max. driehoeken", "Triangle limit")),
            input("slope", tr("Filterhelling", "Filter slope")),
            input("window", tr("Filtervenster (m)", "Filter window (m)")),
        ]))
        .with_control(label("total", " "))
        .with_control(label("result", tr("Terrein voorbereiden…", "Preparing terrain…")))
        .with_control(label("remedy", " "))
        .with_control(Control::Row {
            controls: vec![
                Control::Checkbox { id: "more".into(), label: tr("Meer instellingen", "More settings").into(), default: self.advanced() },
                button("reset", tr("Waarden herstellen", "Reset values")),
                share(1, label("space", "")),
                button("waiting", create),
                Control::StyledButton { id: "create".into(), label: create.into(), action: None, style: ButtonStyle::Primary, align_h: None, width: None },
            ],
            align_h: None, align_v: Some(VerticalAlign::Middle),
        })
    }
}

fn class_name(code: u8, ahn: bool) -> &'static str {
    match code {
        26 if ahn => tr("Kunstwerken", "Structures"),
        1 if ahn => tr("Overig (o.a. begroeiing)", "Other (including vegetation)"),
        0 => tr("Niet ingedeeld", "Never classified"),
        1 => tr("Niet geclassificeerd", "Unclassified"),
        2 => tr("Maaiveld", "Ground"),
        3 => tr("Lage vegetatie", "Low vegetation"),
        4 => tr("Middelhoge vegetatie", "Medium vegetation"),
        5 => tr("Hoge vegetatie", "High vegetation"),
        6 => tr("Gebouw", "Building"),
        7 => tr("Lage ruis", "Low noise"),
        8 => tr("Modelpunt", "Model key point"),
        9 => tr("Water", "Water"),
        10 => tr("Spoor", "Rail"),
        11 => tr("Wegdek", "Road surface"),
        12 => tr("Overlap", "Overlap"),
        13 => tr("Afschermdraad", "Wire guard"),
        14 => tr("Geleider", "Wire conductor"),
        15 => tr("Hoogspanningsmast", "Transmission tower"),
        16 => tr("Draadverbinding", "Wire connector"),
        17 => tr("Brugdek", "Bridge deck"),
        18 => tr("Hoge ruis", "High noise"),
        19 => tr("Bovenleiding", "Overhead structure"),
        20 => tr("Grond buiten meting", "Ignored ground"),
        21 => tr("Sneeuw", "Snow"),
        22 => tr("Tijdelijk object", "Temporal exclusion"),
        _ => tr("Klasse", "Class"),
    }
}

#[derive(Default)]
struct State {
    generation: AtomicU64,
    ready: AtomicU64,
    columns: Mutex<[Vec<u8>; 2]>,
}

enum Work {
    Preview(u64, Box<Form>),
    Draw(u64),
}

struct Preview<'a> {
    state: &'a State,
    target: &'a bridge::Target,
    generation: u64,
}

impl Preview<'_> {
    fn stale(&self) -> bool { self.generation != self.state.generation.load(Ordering::Acquire) }

    fn send(&self, values: Values) {
        if !self.stale() {
            let _ = self.target.sender.post(PluginRequest::UpdatePanel { panel_id: title().into(), values });
        }
    }

    fn message(&self, message: impl Into<String>) {
        self.send(Values::from([("result".into(), Value::Text(message.into()))]));
    }

    fn failed(&self, error: &str) {
        let (said, way_on) = error.split_once(". ").map_or((error.to_owned(), " "), |(said, way_on)| (format!("{said}."), way_on));
        self.send(Values::from([("result".into(), Value::Text(said)), ("remedy".into(), Value::Text(way_on.into()))]));
    }

    fn unread(&self, said: String, source: &Invoer) -> String {
        self.send(["why", "total"].into_iter().map(|id| (id.into(), Value::Visible(false))).collect());
        match source {
            Invoer::Ahn(_) => format!("{}. {}", said.trim_end_matches('.'), tr("Kies Waarden herstellen om het opnieuw te proberen; na een weigering kan dat na twee minuten.", "Choose Reset values to try again; after a refusal this works after two minutes.")),
            Invoer::Bestand(_) => said,
        }
    }

    fn show_classes(&self, read: &ClassCounts, source: &Invoer, classes: &Klassen) {
        let ahn = match source {
            Invoer::Ahn(_) => true,
            Invoer::Bestand(p) => p.file_name().is_some_and(|s| s.to_string_lossy().to_ascii_uppercase().starts_with("AHN")),
        };
        let mut counts: Vec<_> = read.numbered().collect();
        if let Klassen::Lijst(codes) = classes {
            for &code in codes {
                if !counts.iter().any(|&(c, _)| c == code) { counts.push((code, 0)); }
            }
            counts.sort_unstable();
        }
        let ground = counts.iter().any(|&(code, n)| code == 2 && n > 0);
        let filter = matches!(classes, Klassen::Auto) || (*classes == Klassen::Default && !ground);
        let total = read.total();
        let why = if total == 0 {
            tr("Geen punten in dit gebied. Controleer de begrenzing en het coördinatenstelsel.", "No points in this area. Check the boundary and coordinate system.")
        } else if counts.iter().any(|&(_, n)| n == 0) {
            tr("Een gekozen klasse heeft hier geen punten.", "A selected class has no points in this area.")
        } else if counts.is_empty() {
            tr("Geen klassen in dit bestand. Het maaiveld wordt uit de laagste punten bepaald.", "This file has no classes. Ground will be estimated from the lowest points.")
        } else if !ground && filter {
            tr("Geen maaiveldpunten (2) in dit gebied. Het grondfilter gebruikt de laagste punten.", "No ground points (2) in this area. The filter uses the lowest points.")
        } else if filter {
            tr("Het grondfilter gebruikt de laagste punten.", "The ground filter uses the lowest points.")
        } else {
            tr("Kies één of meer klassen.", "Choose one or more classes.")
        };
        let mut options = Values::from([("mode".into(), selected(filter.into())), ("why".into(), Value::Text(why.into()))]);
        options.insert("total".into(), Value::Text(format!("{} {}.", grouped(total as f64, 0), tr("punten in dit gebied", "points in this area"))));
        let mut checks = Values::from([("mode".into(), Value::Enabled(!counts.is_empty())),
            ("slope".into(), Value::Enabled(filter)), ("window".into(), Value::Enabled(filter))]);
        let mut visibility = Values::from([("mode".into(), Value::Visible(!counts.is_empty())), ("why".into(), Value::Visible(true))]);
        let (left, right) = counts.split_at(counts.len().div_ceil(2));
        let mut columns = self.state.columns.lock().unwrap();
        if self.stale() { return; }
        for (i, (id, entries)) in [("left", left), ("right", right)].into_iter().enumerate() {
            let mut indices = Vec::new();
            columns[i] = entries.iter().map(|p| p.0).collect();
            let labels = entries.iter().enumerate().map(|(row, &(code, n))| {
                let chosen = !filter && match classes {
                    Klassen::Lijst(codes) => codes.contains(&code),
                    _ => matches!(code, 2 | 9),
                };
                if chosen { indices.push(row); }
                checks.insert(ocs_plugin_api::dialog::list_row_id(id, row), Value::Enabled(!filter && !matches!(code, 7 | 18)));
                let mark = if chosen { "✓ " } else { "" };
                format!("{mark}{} ({code}) · {} {}", class_name(code, ahn), grouped(n as f64, 0), tr("punten", "points"))
            }).collect();
            options.insert(id.into(), Value::ChoiceOptions { options: labels, selected_index: 0 });
            checks.insert(id.into(), Value::MultiChoice { indices, texts: vec![] });
            visibility.insert(id.into(), Value::Visible(!counts.is_empty()));
        }
        drop(columns);
        self.send(options);
        self.send(checks);
        self.send(visibility);
    }

    fn prepare(&self, base: &CivielOptions, form: &Form, cache: &mut Option<(Request, Samples)>) -> Result<Terrain, String> {
        let request = form.request().map_err(|(field, message)| {
            self.send(Values::from([(format!("{field}:invalid"), Value::Invalid(true))]));
            message
        })?;
        let mut opt = base.clone();
        let v = &request.v;
        let site = bridge::site();
        let project = site.as_ref().map(|s| s.crs.as_str()).unwrap_or_default();
        let code = match &v.invoer {
            Invoer::Ahn(_) => Some("EPSG:28992".to_string()),
            Invoer::Bestand(path) if request.crs.is_empty() => rasterbestand::declared_point_crs(path, None, project)?.map(|p| p.0),
            Invoer::Bestand(_) => {
                opt.source_crs = Some(request.crs.clone());
                opt.source_crs.clone()
            }
        };
        let mut placement = code.as_deref().and_then(crs::known).map(|s| format!("{} · {}", s.code, s.name))
            .unwrap_or_else(|| if project.is_empty() { tr("Tekeningcoördinaten", "Drawing coordinates").into() } else { format!("{} ({project})", tr("Projectstelsel", "Project system")) });
        if !project.is_empty() && code.as_deref().is_some_and(|c| c != project) { placement.push_str(&format!(" → {project}")); }
        if project.is_empty() && code.is_some() {
            placement.push_str(if code.as_deref().is_some_and(|c| crs::plane_unit_in_metres(c) != 1.0) { tr(" · alleen de eenheid omgerekend. Stel voor de juiste plek op de kaart eerst de projectlocatie in", " · only the unit converted. For the right place on the map, set the project location first") } else { tr(" · zonder omzetting", " · no conversion") });
        }
        let mut info = Values::from([("system".into(), Value::Text(placement))]);
        if form.file && request.crs.is_empty() {
            info.insert("crs".into(), Value::Text(code.unwrap_or_default()));
        }
        self.send(info);
        let stale = || self.stale();
        let counted = |counts: &ClassCounts| self.show_classes(counts, &v.invoer, &v.klassen);
        if matches!(&v.klassen, Klassen::Lijst(codes) if codes.is_empty()) {
            if let Some((_, samples)) = cache.as_ref() { counted(samples.counts()); }
            return Err(tr("Kies minstens één klasse zonder ruis.", "Choose at least one class other than noise.").into());
        }
        if cache.as_ref().is_none_or(|(prev, _)| !prev.same_points(&request)) {
            *cache = None;
            let prefix = tr("Punten per klasse tellen", "Counting points by class");
            let samples = bridge::with_selection_at_the_start(Some(vec![]), || {
                Samples::read(&opt, v, request.picked, &stale, &counted, &|p| self.message(format!("{prefix} · {p}")))
            }).map_err(|said| self.unread(said, &v.invoer))?;
            if self.stale() { return Err(String::new()); }
            *cache = Some((request.clone(), samples));
        } else if let Some((last, samples)) = cache.as_mut() {
            *last = request.clone();
            counted(samples.counts());
        }
        let (_, samples) = cache.as_ref().unwrap();
        if number(text(&form.fields, "gap")).ok() != Some(samples.gap()) {
            self.send(Values::from([("gap".into(), Value::Text(fmt(samples.gap())))]));
        }
        self.send(Values::from([("total".into(), Value::Visible(!form.advanced()))]));
        self.message(tr("Benodigd aantal driehoeken bepalen…", "Calculating the number of triangles…"));
        let modelled = samples.has_water_surface();
        let cell = fmt(samples.cell());
        let larger_cells = samples.why_larger_cells(v.cel);
        let detail = if let Some(why) = &larger_cells {
            &format!("{} {cell} m: {why}.", tr("De cellen zijn hier", "Cells here are"))
        } else if modelled {
            tr("Hoogteverschil na bepaling van het waterpeil, met één punt per cel.", "Height difference after modelling the water surface, with one point per cell.")
        } else {
            tr("Het hoogteverschil geldt voor één meetpunt per cel.", "The height difference applies to one measured point per cell.")
        };
        self.send(Values::from([("detail".into(), Value::Text(detail.into()))]));
        let terrain = samples.triangulate(v, &stale, &|_| {})?;
        let count = grouped(terrain.triangles() as f64, 0);
        let (summary, remedy) = if terrain.capped {
            let max = grouped(v.max_driehoeken as f64, 0);
            let limit = format!("{} {max} {}.", tr("Maximum van", "Limit of"), tr("driehoeken bereikt", "triangles reached"));
            let remedy = if larger_cells.is_some() {
                format!("{} {cell} m. {}", tr("De cel is al", "The cell is already"), tr("Sta meer hoogteverschil toe, kies een kleiner gebied of verhoog het maximum.",
                    "Allow a larger height difference, choose a smaller area or raise the limit."))
            } else {
                tr("Sta meer hoogteverschil toe, kies een kleiner gebied, vergroot de cellen of verhoog het maximum.",
                    "Allow a larger height difference, choose a smaller area, use larger cells or raise the limit.").to_owned()
            };
            self.send(Values::from([("result".into(), Value::Text(limit.clone())), ("remedy".into(), Value::Text(remedy.clone()))]));
            let reason = if let Some((difference, n)) = samples.fitting_tolerance(v, &stale, &|tol| {
                self.message(format!("{limit} {} {} m…", tr("Hoogteverschil toetsen", "Testing height difference"), fmt(tol)));
            })? {
                format!("{} m {} {} {}.", fmt(difference), tr("past met", "fits with"), grouped(n as f64, 0), tr("driehoeken", "triangles"))
            } else {
                tr("De oevers, omtrek of openingen vragen meer driehoeken.", "Banks, the outline or gaps need more triangles.").into()
            };
            (format!("{limit} {reason}"), remedy)
        } else {
            let tolerance = fmt(v.tol);
            let used = larger_cells.map_or_else(|| format!("{cell} m"), |_| format!("{cell} m {} {} m", tr("in plaats van", "instead of"), fmt(v.cel)));
            let notes: Vec<String> = samples.water_off_level().into_iter().chain(samples.older_edition()).collect();
            (format!("{tolerance} m {} {count} {} · {} {used}.", tr("is haalbaar met", "is achievable with"), tr("driehoeken", "triangles"), tr("cel", "cell")), if notes.is_empty() { " ".into() } else { notes.join(" ") })
        };
        if !terrain.capped && !self.stale() { self.state.ready.store(self.generation, Ordering::Release); }
        self.send(Values::from([("result".into(), Value::Text(summary)), ("remedy".into(), Value::Text(remedy)), ("waiting".into(), Value::Visible(terrain.capped)), ("create".into(), Value::Visible(!terrain.capped))]));
        Ok(terrain)
    }
}

#[derive(Clone)]
struct Request {
    v: TinVraag,
    picked: Option<Handle>,
    crs: String,
    modified: Option<[Option<(std::time::SystemTime, u64)>; 2]>,
}

impl Request {
    fn same_points(&self, next: &Self) -> bool {
        let mut v = self.v.clone();
        v.tol = next.v.tol;
        if self.picked.is_none() { v.max_driehoeken = next.v.max_driehoeken; }
        self.picked == next.picked && self.modified == next.modified && self.crs == next.crs && v == next.v
    }

    fn stamp(invoer: &Invoer) -> Option<[Option<(std::time::SystemTime, u64)>; 2]> {
        let Invoer::Bestand(path) = invoer else { return None };
        Some([path.clone(), rasterbestand::system_file(path)].map(|file| {
            let metadata = file.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        }))
    }
}

impl Form {
    fn request(&self) -> Result<Request, (&'static str, String)> {
        let fields = &self.fields;
        let invoer = if self.file {
            Invoer::file(text(fields, "file")).map_err(|e| ("file", e))?
        } else {
            Invoer::Ahn(AskedEdition::ALL[index(fields, "edition")])
        };
        let mut v = TinVraag { invoer, klassen: self.classes.clone(), ..TinVraag::default() };
        if let Klassen::Lijst(list) = &v.klassen {
            if list.iter().any(|c| matches!(c, 7 | 18)) {
                return Err(("mode", tr("Kies minstens één klasse zonder ruis.", "Choose at least one class other than noise.").into()));
            }
        }
        let read = |key: &'static str, min, max, error: &str| {
            number(text(fields, key)).ok().filter(|n| n.is_finite() && *n >= min && *n <= max).ok_or_else(|| (key, error.to_string()))
        };
        v.cel = read("cell", 0.05, 100.0, tr("Celgrootte: 0,05 tot 100 m.", "Cell size: 0.05 to 100 m."))?;
        v.tol = read("tol", 0.0, f64::MAX, tr("Het hoogteverschil mag niet negatief zijn.", "Enter a non-negative height difference."))?;
        if !self.automatic_gap {
            v.gat = Some(read("gap", 0.0, f64::MAX, tr("Geef een opening van 0 m of meer.", "Enter a gap of 0 m or more."))?);
        }
        v.max_driehoeken = maximum(text(fields, "max")).ok_or_else(|| ("max", tr("Kies 1.000 tot 2.000.000 driehoeken.", "Choose 1,000 to 2,000,000 triangles.").into()))?;
        if !matches!(v.klassen, Klassen::Lijst(_)) {
            v.smrf.slope = read("slope", 0.01, 5.0, tr("Filterhelling: 0,01 tot 5.", "Filter slope: 0.01 to 5."))?;
            v.smrf.window = read("window", 2.0, 200.0, tr("Filtervenster: 2 tot 200 m.", "Filter window: 2 to 200 m."))?;
        }
        let mut picked = None;
        if index(fields, "area") != 0 {
            match self.area {
                Area::Selected(h) => picked = Some(h),
                Area::Rectangle(corners) => v.gebied = Some(corners.to_vec()),
                _ => return Err(("area", tr("Kies één gesloten polylijn of cirkel.", "Choose one closed polyline or circle.").into())),
            }
        }
        let mut crs = text(fields, "override").to_owned();
        if !crs.is_empty() {
            crs = crs::explicit_code(&crs).and_then(|code| crs::known(&code))
                .ok_or_else(|| ("crs", tr("Onbekend stelsel. Vul een EPSG-code in.", "Unknown system. Enter an EPSG code.").to_owned()))?.code;
        }
        Ok(Request { modified: Request::stamp(&v.invoer), v, picked, crs })
    }
}

fn work(rx: mpsc::Receiver<Work>, state: Arc<State>, base: CivielOptions, target: bridge::Target) {
    let mut cache = None;
    let mut ready = None;
    while let Ok(task) = rx.recv() {
        match task {
            Work::Preview(generation, form) => {
                let show = Preview { state: &state, target: &target, generation };
                if show.stale() { continue; }
                ready = None;
                std::thread::sleep(Duration::from_millis(220));
                if show.stale() { continue; }
                match show.prepare(&base, &form, &mut cache) {
                    Ok(terrain) if !show.stale() && !terrain.capped => ready = Some((generation, terrain)),
                    Err(error) => show.failed(&error),
                    _ => {}
                }
            }
            Work::Draw(expected) => {
                let Some((generation, terrain)) = ready.take() else { return };
                if generation != expected { return; }
                let (request, samples) = cache.take().unwrap();
                let [x, y, u, v] = terrain.bounds();
                let error = fmt(terrain.error_m);
                let (result, notes) = bridge::with_signs_of_life(title(), |progress| api::run(title(), || {
                    if request.modified != Request::stamp(&request.v.invoer) {
                        return Err(tr("Bestand gewijzigd. Kies het opnieuw.", "The file changed. Choose it again.").into());
                    }
                    samples.draw(&request.v, terrain, &Choice::Default, progress)
                }));
                match result {
                    Ok(message) => {
                        if bridge::view_rect().is_some_and(|[w,s,e,n]| u < w || x > e || v < s || y > n) {
                            let margin = 0.1 * (u - x).max(v - y);
                            let _ = bridge::zoom_window([x - margin, y - margin], [u + margin, v + margin]);
                        }
                        bridge::info(&format!("{message} {} {error} m.", tr("Grootste hoogteverschil", "Maximum height difference")));
                    }
                    Err(e) => bridge::error(&e),
                }
                api::warning(&notes).into_iter().for_each(bridge::push_info);
                return;
            }
        }
    }
}

enum Step { Form, Pick, First, Second([f64; 2]), Create }

struct Window {
    form: Form,
    step: Step,
    state: Arc<State>,
    jobs: mpsc::Sender<Work>,
    ctx: Ctx,
}

pub fn open(host: &mut dyn HostApi, base: CivielOptions, file: Option<String>) -> Result<(), String> {
    let ctx = Ctx::new(&base)?;
    let target = bridge::target().ok_or(tr("Geen tekening actief.", "No active drawing."))?;
    let mut fields = defaults();
    let area = match host.selection().as_slice() {
        [] => Area::Whole,
        [h] => Area::Selected(*h),
        _ => Area::Several,
    };
    fields.insert("area".into(), selected(usize::from(area != Area::Whole)));
    let from_file = file.is_some();
    if let Some(path) = file { fields.insert("file".into(), Value::FilePath(path)); }
    let form = Form { fields, automatic_gap: true, file: from_file, area, classes: Klassen::Default };
    let (jobs, rx) = mpsc::channel();
    let state = Arc::new(State::default());
    let window = Window { form, step: Step::Form, state: state.clone(), jobs, ctx };
    let site = bridge::site();
    std::thread::spawn(move || bridge::with_command_context(target.clone(), site, None, || work(rx, state, base, target)));
    window.refresh();
    bridge::start_interactive(host, Box::new(window));
    Ok(())
}

impl Drop for Window {
    fn drop(&mut self) { if !matches!(self.step, Step::Create) { self.invalidate(); } }
}

impl Window {
    fn invalidate(&self) -> u64 { self.state.generation.fetch_add(1, Ordering::AcqRel) + 1 }

    fn refresh(&self) {
        let _ = self.jobs.send(Work::Preview(self.invalidate(), Box::new(self.form.clone())));
    }

    fn picked(&mut self, area: Area) -> CommandStep {
        self.form.area = area;
        self.form.fields.insert("area".into(), selected(1));
        if matches!(&self.form.classes, Klassen::Lijst(list) if list.is_empty()) { self.form.classes = Klassen::Default; }
        self.step = Step::Form;
        self.refresh();
        CommandStep::NeedPoint
    }

    fn classes(&self) -> Klassen {
        let fields = &self.form.fields;
        if index(fields, "mode") == 1 { return Klassen::Auto; }
        let columns = self.state.columns.lock().unwrap();
        let mut codes = Vec::new();
        for (i, id) in ["left","right"].iter().enumerate() {
            if let Some(Value::MultiChoice { indices, .. }) = fields.get(*id) {
                codes.extend(indices.iter().filter_map(|&row| columns[i].get(row).copied()));
            }
        }
        Klassen::Lijst(codes)
    }
}

impl InteractiveCommand for Window {
    fn prompt(&self) -> String {
        match self.step {
            Step::Pick => tr("Kies één gesloten polylijn of cirkel", "Choose one closed polyline or circle"),
            Step::First => tr("Kies de eerste hoek", "Pick the first corner"),
            Step::Second(_) => tr("Kies de tegenoverliggende hoek", "Pick the opposite corner"),
            _ => title(),
        }.into()
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        matches!(self.step, Step::Form).then(|| self.form.dialog())
    }

    fn needs_object_pick(&self) -> bool { matches!(self.step, Step::Pick) }

    fn on_object_pick(&mut self, h: Handle, _: [f64; 3]) -> CommandStep { self.picked(Area::Selected(h)) }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let point = self.ctx.from_drawing([pt[0], pt[1]]);
        match self.step {
            Step::First => { self.step = Step::Second(point); CommandStep::NeedPoint }
            Step::Second(first) => self.picked(Area::Rectangle([first, point])),
            _ => CommandStep::NeedPoint,
        }
    }

    fn on_dialog_action(&mut self, event: DialogEvent) -> Action {
        let id = event.control_id.as_str();
        if id == "create" {
            if self.state.ready.load(Ordering::Acquire) != self.state.generation.load(Ordering::Acquire) {
                return Action::UpdateValues(Values::from([("create".into(), Value::Visible(false)), ("waiting".into(), Value::Visible(true))]));
            }
            self.step = Step::Create;
            return Action::Submit;
        }
        self.form.fields.extend(event.current_values);
        if id == "more" {
            let advanced = self.form.advanced();
            let mut fields = Values::from(EXTRA.map(|k| (k.into(), Value::Visible(advanced))));
            fields.insert("detail".into(), Value::Visible(!advanced));
            fields.insert("total".into(), Value::Visible(!advanced));
            return Action::UpdateValues(fields);
        }
        if id == "pick" || (id == "area" && index(&self.form.fields, "area") == self.form.area.choices(self.form.file).len() - 1) {
            self.invalidate();
            self.step = if id == "pick" { Step::Pick } else { Step::First };
            return Action::Submit;
        }
        let mut changes = Values::from([
            ("create".into(), Value::Visible(false)), ("waiting".into(), Value::Visible(true)),
            ("result".into(), Value::Text(tr("Terrein voorbereiden…", "Preparing terrain…").into())),
            ("remedy".into(), Value::Text(" ".into())),
        ]);
        for key in ["cell", "tol", "file", "crs", "area", "mode"].into_iter().chain(EXTRA) {
            changes.insert(format!("{key}:invalid"), Value::Invalid(false));
        }
        match id {
            "file" | "edition" | "area" => {
                if id != "area" || matches!(&self.form.classes, Klassen::Lijst(list) if list.is_empty()) { self.form.classes = Klassen::Default; }
                if id == "file" {
                    self.form.fields.remove("override");
                    changes.insert("crs".into(), Value::Text(String::new()));
                    changes.insert("system".into(), Value::Text(" ".into()));
                }
                changes.insert("total".into(), Value::Text(" ".into()));
                changes.insert("mode".into(), Value::Enabled(false));
                for k in ["left", "right"] {
                    changes.insert(k.into(), Value::ChoiceOptions { options: vec![], selected_index: 0 });
                }
                changes.insert("why".into(), Value::Text(" ".into()));
            }
            "crs" => {
                self.form.fields.insert("override".into(), Value::Text(text(&self.form.fields, "crs").into()));
                changes.insert("system".into(), Value::Text(" ".into()));
            }
            "left" | "right" | "mode" => {
                self.form.classes = self.classes();
                if let Klassen::Lijst(codes) = &mut self.form.classes {
                    if id == "mode" && codes.is_empty() {
                        codes.extend(self.state.columns.lock().unwrap().iter().flatten().filter(|c| matches!(c, 2 | 9)));
                    }
                }
            }
            "gap" => self.form.automatic_gap = false,
            "reset" => {
                self.form.automatic_gap = true;
                changes.extend(defaults());
            }
            _ => {}
        }
        self.form.fields.extend(changes.iter().filter(|(_, v)| matches!(v, Value::Text(_))).map(|(k, v)| (k.clone(), v.clone())));
        self.refresh();
        Action::UpdateValues(changes)
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        if let DialogResponse::Submitted(_) = response {
            match self.step {
                Step::Pick | Step::First => return CommandStep::NeedPoint,
                Step::Create => { let _ = self.jobs.send(Work::Draw(self.state.generation.load(Ordering::Acquire))); }
                _ => {}
            }
        }
        CommandStep::Done
    }
}
