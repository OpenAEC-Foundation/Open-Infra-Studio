use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::imkl::{self, Contents, LeftOut, Why};
use super::klic_extra::{Area, Attachment, THEME_DETAIL, THEME_EV};
use super::vector::Feature;
use crate::lang::{tr, tr_format};

#[derive(Default)]
pub struct Levering {
    pub meldnummer: String,
    pub features: Vec<Feature>,
    pub themes: BTreeMap<String, usize>,
    pub operators: Vec<String>,
    pub contents: Contents,
    pub extras: super::klic_extra::Extras,
    pub source: std::path::PathBuf,
    pub file: String,
    pub not_read: Vec<String>,
}

fn is_a_request_number(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn is_as_the_kadaster_numbers(text: &str) -> bool {
    const LETTER_AFTER_THE_YEAR: usize = 2;
    text.is_ascii() && text.len() >= 8 && text.bytes().enumerate().all(|(at, c)| if at == LETTER_AFTER_THE_YEAR { c.is_ascii_alphabetic() } else { c.is_ascii_digit() })
}

fn notification_number(stem: &str) -> &str {
    match stem.strip_prefix("GI_gebiedsinformatielevering_") {
        Some(rest) => rest.split('_').next().unwrap_or(""),
        None => stem.rsplit('_').nth(1).unwrap_or(""),
    }
}

pub fn read(path: &Path) -> Result<Levering, String> {
    let super::klic_extra::GiFile { name: file, xml, not_read } = super::klic_extra::gi_xml(path)?;
    let doc = super::klic_extra::document(&xml)?;
    let in_the_file = doc.descendants().find(|n| n.tag_name().name() == "klicMeldnummer").and_then(|n| n.text()).map(str::trim);
    let of_the_name = notification_number(&file);
    let meldnummer = in_the_file.into_iter().chain([of_the_name]).find(|text| is_a_request_number(text)).unwrap_or_default().to_string();
    let mut contents = imkl::read(&doc, &meldnummer);
    if contents.in_file.is_empty() {
        return Err(tr("geen KLIC-levering: er staan geen IMKL-objecten in het bestand", "not a KLIC delivery: there are no IMKL objects in the file").into());
    }
    let mut features = std::mem::take(&mut contents.features);
    let mut themes = BTreeMap::new();
    let mut operators: Vec<String> = Vec::new();
    for f in &mut features {
        let condition = Condition::of(f);
        if thema(f) != imkl::REQUEST_AREA_THEME {
            f.props.insert("status".into(), condition.in_words(attr(f, "currentStatus")).into());
        }
        for theme in self::themes(f) {
            *themes.entry(theme.to_string()).or_insert(0) += 1;
        }
        if let Some(op) = f.props.get("netbeheerder").and_then(Value::as_str) {
            if !operators.iter().any(|o| o == op) {
                operators.push(op.to_string());
            }
        }
    }
    operators.sort();
    let extras = super::klic_extra::extras(&doc);
    for (theme, kind) in [(THEME_EV, "eis_voorzorgsmaatregel"), (THEME_DETAIL, "extra_detailinfo")] {
        let n = extras.count(kind);
        if n > 0 {
            themes.insert(theme.to_string(), n);
        }
    }
    Ok(Levering { meldnummer, features, themes, operators, contents, extras, source: path.to_path_buf(), file, not_read })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Condition {
    InUse,
    Planned,
    OutOfUse,
    Unknown,
}

impl Condition {
    fn of(f: &Feature) -> Self {
        match attr(f, "currentStatus") {
            Some("functional") => Condition::InUse,
            Some("projected") => Condition::Planned,
            Some("disused") => Condition::OutOfUse,
            _ => Condition::Unknown,
        }
    }

    fn in_words(self, written: Option<&str>) -> String {
        match self {
            Condition::InUse => "in gebruik".into(),
            Condition::Planned => "geprojecteerd (nog niet aangelegd)".into(),
            Condition::OutOfUse => "buiten gebruik (ligt nog in de grond)".into(),
            Condition::Unknown => written.map_or("niet vermeld".into(), |word| format!("onbekend ({word})")),
        }
    }

    fn on_the_label(self) -> &'static str {
        match self {
            Condition::InUse => "",
            Condition::Planned => tr("(geprojecteerd)", "(planned)"),
            Condition::OutOfUse => tr("(buiten gebruik)", "(out of use)"),
            Condition::Unknown => tr("(status onbekend)", "(status unknown)"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Underground,
    OnTheGround,
    AboveTheGround,
}

impl Position {
    pub fn stated(vertical_position: Option<&str>) -> Self {
        match vertical_position {
            Some("onGroundSurface") => Position::OnTheGround,
            Some("suspendedOrElevated") => Position::AboveTheGround,
            _ => Position::Underground,
        }
    }

    pub fn of(f: &Feature) -> Self {
        Position::stated(attr(f, "verticalPosition"))
    }
}

pub fn depths_of_its_own(f: &Feature) -> usize {
    f.props.get(imkl::DEPTHS_OF_ITS_OWN).and_then(Value::as_u64).unwrap_or(0) as usize
}

const WIDEST_M: f64 = 3.0;

const MATERIALS: [&str; 49] = [
    "pvc", "pvc-u", "upvc", "spvc", "cpvc", "pe", "pe80", "pe100", "hdpe", "ldpe", "mdpe", "hpe", "polyetheen", "polyethylene", "pex", "pp", "polypropeen", "polypropylene", "abs", "gvk", "grp", "polyester",
    "st", "staal", "steel", "rvs", "stainless", "gietijzer", "gietijzeren", "grijsgietijzer", "nodulairgietijzer", "grijs", "grey", "nodulair", "ductile", "cast", "iron", "castiron",
    "beton", "concrete", "asbest", "asbestos", "asbestcement", "ac", "gres", "clay", "koper", "copper", "bitumen",
];

fn metres_in(unit: &str) -> Option<f64> {
    match unit.to_lowercase().as_str() {
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Some(0.001),
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Some(0.01),
        "m" | "meter" | "meters" | "metre" | "metres" => Some(1.0),
        _ => None,
    }
}

fn names_only_materials(text: &str) -> bool {
    let words = text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '/' | '(' | ')')).filter(|word| !word.is_empty());
    words.map(str::to_lowercase).all(|word| MATERIALS.contains(&word.as_str()))
}

fn number_and_unit(stated: &str) -> Option<(f64, Option<f64>)> {
    let stated = stated.trim();
    let (number, rest) = stated.split_at(stated.find(|c: char| !matches!(c, '0'..='9' | '.' | ',')).unwrap_or(stated.len()));
    let rest = rest.trim_start();
    let (word, after) = rest.split_at(rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len()));
    let unit = metres_in(word);
    let besides = if unit.is_some() { after } else { rest };
    names_only_materials(besides).then_some((number.replace(',', ".").parse().ok()?, unit))
}

fn as_a_width(metres: f64) -> Option<f64> {
    (metres > 0.0 && metres <= WIDEST_M).then_some(metres)
}

pub fn width_with_its_unit(stated: &str) -> Option<f64> {
    let (number, unit) = number_and_unit(stated)?;
    as_a_width(number * unit?)
}

pub fn width_as_written_by_hand(stated: &str) -> Option<f64> {
    const LARGEST_IN_METRES: f64 = 5.0;
    let (number, unit) = number_and_unit(stated)?;
    as_a_width(number * unit.unwrap_or(if number > LARGEST_IN_METRES { 0.001 } else { 1.0 }))
}

#[derive(Default)]
pub struct Widths {
    pub from_the_delivery: usize,
    assumed: usize,
    unusable: BTreeMap<String, usize>,
}

impl Widths {
    pub fn stated(f: &Feature) -> Option<f64> {
        attr(f, "diameter").and_then(width_with_its_unit)
    }

    pub fn add(&mut self, f: &Feature) {
        if Self::stated(f).is_some() {
            self.from_the_delivery += 1;
            return;
        }
        self.assumed += 1;
        if let Some(stated) = attr(f, "diameter") {
            *self.unusable.entry(stated.to_string()).or_default() += 1;
        }
    }

    pub fn told(&self) -> String {
        let mut told = tr_format!(
            " Dikte uit de levering: {}; AANGENOMEN dikte per thema, want zonder bruikbare diameter: {}.",
            " Thickness from the delivery: {}; ASSUMED thickness per theme, for want of a usable diameter: {}.",
            self.from_the_delivery,
            self.assumed
        );
        if !self.unusable.is_empty() {
            let values: Vec<String> = self.unusable.iter().map(|(stated, n)| format!("{n}× \"{stated}\"")).collect();
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            told.push_str(&tr_format!(" Opgegeven diameter niet bruikbaar: {}.", " Stated diameter not usable: {}.", named(&values)));
        }
        told
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Plan,
    Model,
}

#[derive(Default)]
pub struct Drawn {
    kinds_without_heights: BTreeMap<String, usize>,
    ids_without_heights: Vec<String>,
    kinds_without_ground: BTreeMap<String, usize>,
    ids_without_ground: Vec<String>,
    without_ground: BTreeMap<(String, String), (usize, f64)>,
    kinds: BTreeMap<String, usize>,
    conditions: BTreeMap<Condition, usize>,
    with_depth: usize,
    orphans: usize,
    on_the_ground: usize,
    above_the_ground: usize,
    without_theme: usize,
    several_themes: usize,
    without_operator: usize,
    not_chosen: BTreeMap<String, usize>,
}

impl Drawn {
    pub fn add(&mut self, f: &Feature) {
        self.add_kind(kind(f));
        if thema(f) == imkl::REQUEST_AREA_THEME {
            return;
        }
        *self.conditions.entry(Condition::of(f)).or_default() += 1;
        self.with_depth += (depths_of_its_own(f) > 0) as usize;
        self.orphans += object(f).is_some_and(|on| crate::nlcs::klic_object("wees", kind(f)).is_some_and(|orphan| orphan.id == on.id)) as usize;
        self.on_the_ground += (Position::of(f) == Position::OnTheGround) as usize;
        self.above_the_ground += (Position::of(f) == Position::AboveTheGround) as usize;
        self.without_theme += !imkl::is_theme(thema(f)) as usize;
        self.several_themes += (themes(f).count() > 1) as usize;
        self.without_operator += attr(f, "netbeheerder").is_none() as usize;
    }

    pub fn add_kind(&mut self, kind: &str) {
        *self.kinds.entry(kind.to_string()).or_default() += 1;
    }

    pub fn not_chosen(&mut self, kind: &str) {
        *self.not_chosen.entry(kind.to_string()).or_default() += 1;
    }

    pub fn without_heights(&mut self, f: &Feature) {
        *self.kinds_without_heights.entry(kind(f).to_string()).or_default() += 1;
        self.ids_without_heights.extend(attr(f, "gmlId").map(str::to_owned));
    }

    pub fn without_ground(&mut self, f: &Feature, metres: f64, drawn_in_part: bool) {
        if !drawn_in_part {
            *self.kinds_without_ground.entry(kind(f).to_string()).or_default() += 1;
        }
        self.ids_without_ground.extend(attr(f, "gmlId").map(str::to_owned));
        let operator = attr(f, "netbeheerder").unwrap_or(tr("onbekende netbeheerder", "an unknown network operator"));
        let (objects, missing) = self.without_ground.entry((theme_label(thema(f)).to_owned(), operator.to_owned())).or_default();
        *objects += 1;
        *missing += metres;
    }

    pub fn told_without_ground(&self) -> String {
        if self.without_ground.is_empty() {
            return String::new();
        }
        let of_whom: Vec<String> = self.without_ground.iter().map(|((theme, operator), (objects, metres))| {
            let missing = if *metres > 0.0 { format!(" ({metres:.0} m)") } else { String::new() };
            tr_format!("{objects}× {theme} van {operator}{missing}", "{objects}× {theme} of {operator}{missing}")
        }).collect();
        let ids: Vec<&str> = self.ids_without_ground.iter().map(String::as_str).collect();
        tr_format!(
            " LET OP: NIET of maar deels in 3D, want binnen 80 m is geen maaiveldhoogte bekend: {} ({}). Ze staan wel in de levering: ga hier niet uit van lege grond. In de tekening staat op die plaatsen een tekst die dit zegt.",
            " NOTE: NOT or only partly in 3D, because no ground height is known within 80 m: {} ({}). They are in the delivery: do not take this for empty ground. In the drawing a text says so at those places.",
            of_whom.join(", "),
            named(&ids),
        )
    }

    pub fn told_without_heights(&self, why: &str) -> String {
        if self.kinds_without_heights.is_empty() {
            return String::new();
        }
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for (kind, n) in &self.kinds_without_heights {
            *kinds.entry(told_as(kind)).or_default() += n;
        }
        let ids: Vec<&str> = self.ids_without_heights.iter().map(String::as_str).collect();
        tr_format!(
            " LET OP: NIET getekend, want de hoogten zijn niet opgehaald ({why}): {} ({}). Ze staan wel in de levering: ga hier niet uit van lege grond. Wat er al van stond, is niet gewijzigd. Importeer de levering later opnieuw, dan komen ze erbij; wis tot dan niets van deze levering.",
            " NOTE: NOT drawn, because the heights were not fetched ({why}): {} ({}). They are in the delivery: do not take this for empty ground. What was already there of them was not changed. Import the delivery again later to add them; until then, erase nothing of this delivery.",
            listed(&kinds),
            named(&ids),
        )
    }

    pub fn total(&self) -> usize {
        self.kinds.values().sum()
    }
}

const ANY_LINE: &str = "cable or pipe";

fn told_as(kind: &str) -> &str {
    if imkl::is_line(kind) { ANY_LINE } else { kind }
}

pub fn kind_label(kind: &str) -> String {
    match kind {
        "Elektriciteitskabel" | "Telecommunicatiekabel" | "OlieGasChemicalienPijpleiding" | "ThermischePijpleiding" | "Waterleiding" | "Rioolleiding" | "Overig" | ANY_LINE => tr("kabel of leiding", "cable or pipe"),
        "Mantelbuis" => tr("mantelbuis", "casing"),
        "Kabelbed" => tr("kabelbed", "cable bed"),
        "Duct" => tr("kabelgoot (duct)", "duct"),
        "Appurtenance" => tr("hulpstuk", "fitting"),
        "Kast" => tr("kast", "cabinet"),
        "Mangat" => tr("mangat", "manhole"),
        "Mast" => tr("mast", "mast"),
        "Toren" => tr("toren", "tower"),
        "TechnischGebouw" => tr("technisch gebouw", "technical building"),
        "Annotatie" => tr("tekst", "note"),
        "Maatvoering" => tr("maatvoering", "dimension"),
        "ExtraGeometrie" => tr("extra vorm", "extra shape"),
        "EigenTopografie" => tr("eigen topografie van de beheerder", "operator's own topography"),
        "DiepteTovMaaiveld" => tr("diepte onder maaiveld", "depth below ground level"),
        "DiepteNAP" => tr("hoogte ten opzichte van NAP", "level relative to NAP"),
        "Graafpolygoon" => tr("graafpolygoon", "dig polygon"),
        "Orientatiepolygoon" => tr("oriëntatiepolygoon", "orientation polygon"),
        "Informatiepolygoon" => tr("informatiepolygoon", "information polygon"),
        "AanduidingEisVoorzorgsmaatregel" => tr("gebied met een eis voorzorgsmaatregel", "area with a precaution requirement"),
        "ExtraDetailinfo" => tr("extra detailinfo", "extra detail"),
        "Belang" => tr("belang van een beheerder", "operator's interest"),
        "GebiedsinformatieAanvraag" => tr("aanvraag", "request"),
        other => return tr_format!("{other} (soort die dit programma niet kent)", "{other} (a kind this program does not know)"),
    }
    .to_string()
}

fn least_worrying(kind: &str) -> usize {
    ["Kast", "Mangat", "Mast", "Toren", "TechnischGebouw", "Maatvoering", "Annotatie", "ExtraGeometrie", "EigenTopografie"].iter().position(|k| *k == kind).map_or(0, |at| at + 1)
}

fn listed(kinds: &BTreeMap<&str, usize>) -> String {
    let mut kinds: Vec<_> = kinds.iter().filter(|(_, n)| **n > 0).collect();
    kinds.sort_by_key(|(kind, _)| least_worrying(kind));
    kinds.iter().map(|(kind, n)| format!("{n}× {}", kind_label(kind))).collect::<Vec<_>>().join(", ")
}

fn named(ids: &[&str]) -> String {
    const NAMED: usize = 3;
    let more = ids.len().saturating_sub(NAMED);
    let names = ids[..ids.len().min(NAMED)].join(", ");
    if more > 0 { tr_format!("{names} en nog {more}", "{names} and {more} more") } else { names }
}

impl LeftOut {
    pub fn label(&self) -> String {
        kind_label(&self.kind)
    }

    pub fn reason(&self) -> &'static str {
        match self.why {
            Why::RouteMissing => tr("het tracé staat niet in de levering", "the route is not in the delivery"),
            Why::NoPlace => tr("geen bruikbare plaats", "no usable place"),
            Why::NotInRd => tr("niet in RD opgegeven", "not given in RD"),
            Why::KindNotRead if imkl::is_depth(&self.kind) => tr("diepte, nog niet overgenomen", "depth, not taken over yet"),
            Why::KindNotRead => tr("deze soort wordt nog niet getekend", "this kind is not drawn yet"),
            Why::RouteWithoutObject => tr("tracé waar geen kabel of leiding bij genoemd is", "route for which no cable or pipe is named"),
            Why::Administration => tr("gegeven zonder plaats", "record without a place"),
        }
    }
}

impl Levering {
    pub fn import_label(&self) -> String {
        format!("KLIC {}", self.meldnummer)
    }

    pub fn once_labelled(&self) -> Option<String> {
        self.number_when_drawn_by_the_file_name().map(|number| format!("KLIC {number}"))
    }

    pub fn number_when_drawn_by_the_file_name(&self) -> Option<&str> {
        Some(self.number_of_the_file()).filter(|number| *number != self.meldnummer && !is_as_the_kadaster_numbers(number))
    }

    pub fn other_delivery_in_the_file_name(&self) -> Option<&str> {
        Some(self.number_of_the_file()).filter(|number| *number != self.meldnummer && is_as_the_kadaster_numbers(number))
    }

    fn number_of_the_file(&self) -> &str {
        notification_number(&self.file)
    }

    pub fn with_a_place(&self) -> usize {
        let all: usize = self.contents.in_file.iter().filter(|(kind, _)| !Contents::is_data(kind)).map(|(_, n)| n).sum();
        all - self.contents.left_out.iter().filter(|left| left.why == Why::Administration).count()
    }

    pub fn lies_elsewhere(&self, site: &super::site::Site) -> Result<String, String> {
        let to_site = super::vector::data_to_site(site, "EPSG:28992", &[])?;
        let from_the_project = |feature: &Feature| feature.distance_to(site.bbox(), &*to_site);
        let nearest = self.features.iter().map(from_the_project).chain(self.extras.areas.iter().map(|area| from_the_project(&area.shape()))).fold(f64::INFINITY, f64::min);
        if nearest == 0.0 || nearest.is_infinite() {
            return Ok(String::new());
        }
        let away = nearest * site.crs_unit_in_metres();
        let away = if away < 1000.0 { format!("{away:.0} m") } else { format!("{:.0} km", away / 1000.0) };
        Ok(tr_format!(" LET OP: deze levering ligt helemaal buiten het projectgebied, {away} verderop. Controleer of dit de levering van dit project is.", " NOTE: this delivery lies entirely outside the project area, {away} away. Check whether this is the delivery of this project."))
    }

    pub fn told(&self, drawn: &Drawn, view: View) -> String {
        let contents = &self.contents;
        let left = |why: Why| contents.left_out.iter().filter(move |left| left.why == why);
        let mut told = String::new();
        if !self.not_read.is_empty() {
            told.push_str(&tr_format!(" LET OP: in deze zip staan meer leveringen. Gelezen is {}; NIET gelezen: {}.", " NOTE: this zip holds more deliveries. Read: {}; NOT read: {}.", self.file, self.not_read.join(", ")));
        }
        if !contents.in_file.keys().any(|kind| imkl::is_on_the_network(kind)) {
            told.push_str(tr(" LET OP: in deze levering staat geen enkele kabel of leiding.", " NOTE: there is not a single cable or pipe in this delivery."));
        }
        if !contents.supplier_gave_everything() {
            told.push_str(tr(" LET OP: deze levering is niet compleet. Waar niets getekend is, kan toch iets liggen.", " NOTE: this delivery is not complete. Where nothing is drawn, something may still lie."));
            if !contents.silent_operators.is_empty() {
                told.push_str(&tr_format!(" Geen gegevens gekregen van: {}.", " No data received from: {}.", contents.silent_operators.join(", ")));
            }
        }
        for (why, nl, en) in [
            (Why::RouteMissing, "want het tracé staat niet in de levering", "because the route is not in the delivery"),
            (Why::NotInRd, "want de plaats is niet in RD opgegeven", "because the place is not given in RD"),
            (Why::NoPlace, "want de plaats ontbreekt of is onleesbaar", "because the place is missing or unreadable"),
        ] {
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for left in left(why) {
                *kinds.entry(told_as(&left.kind)).or_default() += 1;
            }
            if !kinds.is_empty() {
                let ids: Vec<&str> = left(why).map(|left| left.id.as_str()).collect();
                told.push_str(&tr_format!(" NIET getekend, {}: {} ({}).", " NOT drawn, {}: {} ({}).", tr(nl, en), listed(&kinds), named(&ids)));
            }
        }
        let mut not_read: BTreeMap<&str, usize> = BTreeMap::new();
        let mut outside: BTreeMap<&str, usize> = BTreeMap::new();
        for (kind, in_file) in contents.in_file.iter().filter(|(kind, _)| !Contents::is_data(kind)) {
            let explained = contents.left_out.iter().filter(|left| left.kind == *kind && left.why != Why::KindNotRead).count();
            let missing = in_file.saturating_sub(drawn.kinds.get(kind).copied().unwrap_or(0) + drawn.kinds_without_heights.get(kind).copied().unwrap_or(0) + drawn.kinds_without_ground.get(kind).copied().unwrap_or(0) + explained);
            let marked = !imkl::is_on_the_network(kind);
            if left(Why::KindNotRead).any(|left| left.kind == *kind) || (view == View::Model && marked) {
                if !imkl::is_depth(kind) {
                    not_read.insert(kind, missing);
                }
            } else {
                *outside.entry(told_as(kind)).or_default() += missing.saturating_sub(drawn.not_chosen.get(kind).copied().unwrap_or(0));
            }
        }
        if !not_read.is_empty() {
            told.push_str(&tr_format!(" Niet getekend, wel in de levering: {}.", " Not drawn, but in the delivery: {}.", listed(&not_read)));
        }
        if outside.values().any(|n| *n > 0) {
            told.push_str(&tr_format!(" Niet getekend, want buiten het projectgebied: {}.", " Not drawn, because outside the project area: {}.", listed(&outside)));
        }
        let not_chosen: usize = drawn.not_chosen.values().sum();
        if not_chosen > 0 {
            told.push_str(&tr_format!(" Niet getekend, want bij een thema dat u niet koos: {not_chosen}.", " Not drawn, because of a theme you did not choose: {not_chosen}."));
        }
        if !contents.partly_drawn.is_empty() {
            let ids: Vec<&str> = contents.partly_drawn.iter().map(String::as_str).collect();
            told.push_str(&tr_format!(" Maar deels getekend, want een deel van het tracé ontbreekt of is niet te lezen: {} ({}).", " Drawn only in part, because part of the route is missing or cannot be read: {} ({}).", ids.len(), named(&ids)));
        }
        let count = |condition| drawn.conditions.get(&condition).copied().unwrap_or(0);
        let conditions = [
            (count(Condition::OutOfUse), tr("buiten gebruik maar nog in de grond", "out of use but still in the ground")),
            (count(Condition::Planned), tr("geprojecteerd en nog niet aangelegd", "planned and not built yet")),
            (count(Condition::Unknown), tr("zonder leesbare status", "without a readable status")),
        ];
        let conditions: Vec<String> = conditions.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        if !conditions.is_empty() {
            told.push_str(&tr_format!(
                " Let op de status: {}. Ze staan op dezelfde lagen als wat in gebruik is; de status staat in de objectgegevens{}.",
                " Mind the status: {}. They are on the same layers as what is in use; the status is in the object data{}.",
                conditions.join(", "),
                if view == View::Plan { tr(" en op het label, waar er een staat", " and on the label, where there is one") } else { "" }
            ));
        }
        if view == View::Model && drawn.on_the_ground > 0 {
            told.push_str(&tr_format!(" Volgens de levering op het maaiveld en daar getekend: {}.", " On the ground according to the delivery, and drawn there: {}.", drawn.on_the_ground));
        }
        if view == View::Model && drawn.above_the_ground > 0 {
            told.push_str(&tr_format!(" Volgens de levering boven de grond, zonder hoogte, en daarom op het maaiveld getekend: {}.", " Above the ground according to the delivery, without a height, so drawn on the ground: {}.", drawn.above_the_ground));
        }
        told.push_str(&self.told_of_depth(drawn, view));
        if view == View::Plan && drawn.orphans > 0 {
            told.push_str(&tr_format!(" LET OP: weesleidingen: {} (op KL-WEESLEIDING). NLCS tekent die als losse stippen, dus ze vallen in de tekening nauwelijks op.", " NOTE: orphan lines: {} (on KL-WEESLEIDING). NLCS draws them as loose dots, so they hardly stand out in the drawing.", drawn.orphans));
        }
        let missing: Vec<&str> = contents.pointing_to_a_missing_depth.iter().map(String::as_str).collect();
        if !missing.is_empty() {
            told.push_str(&tr_format!(" Verwijst naar een diepte die niet in de levering staat: {} ({}).", " Refers to a depth that is not in the delivery: {} ({}).", missing.len(), named(&missing)));
        }
        if drawn.without_theme > 0 {
            told.push_str(&tr_format!(" Thema onbekend: {} (op KL-TRACE of KL-MANTELBUIS).", " Theme unknown: {} (on KL-TRACE or KL-MANTELBUIS).", drawn.without_theme));
        }
        if drawn.several_themes > 0 {
            told.push_str(&tr_format!(" Bij meer dan één thema: {}; ze staan allemaal in de objectgegevens.", " Belonging to more than one theme: {}; all are in the object data.", drawn.several_themes));
        }
        if drawn.without_operator > 0 {
            told.push_str(&tr_format!(" Netbeheerder onbekend: {}.", " Network operator unknown: {}.", drawn.without_operator));
        }
        let loose = left(Why::RouteWithoutObject).count();
        if loose > 0 {
            told.push_str(&tr_format!(" Tracés waar geen kabel of leiding bij genoemd is, niet getekend: {loose}.", " Routes for which no cable or pipe is named, not drawn: {loose}."));
        }
        let mut records: BTreeMap<&str, usize> = BTreeMap::new();
        for left in left(Why::Administration) {
            *records.entry(&left.kind).or_default() += 1;
        }
        if !records.is_empty() {
            told.push_str(&tr_format!(" Gegevens zonder plaats: {}.", " Records without a place: {}.", listed(&records)));
        }
        told
    }

    fn told_of_depth(&self, drawn: &Drawn, view: View) -> String {
        let (depths, usual) = (self.contents.depths(), self.contents.usual_depths);
        let stated: Vec<String> = [(depths, tr("op een punt", "at a point")), (usual, tr("gebruikelijk voor een heel net", "usual for a whole network"))].iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n}× {what}")).collect();
        if stated.is_empty() {
            return tr(" De levering geeft geen diepte.", " The delivery gives no depth.").into();
        }
        let mut told = tr_format!(" Dieptes in de levering, nog niet overgenomen: {}.", " Depths in the delivery, not taken over yet: {}.", stated.join(", "));
        if drawn.with_depth > 0 {
            told.push_str(&match view {
                View::Plan => tr_format!(" Getekende objecten met een eigen diepte in de levering, die niet in de tekening staat: {}.", " Drawn objects with a depth of their own in the delivery, which is not in the drawing: {}.", drawn.with_depth),
                View::Model => tr_format!(" LET OP: met een eigen diepte in de levering, maar hier toch op de aangenomen diepte: {}.", " NOTE: with a depth of their own in the delivery, but at the assumed depth here: {}.", drawn.with_depth),
            });
        }
        told
    }
}

pub fn thema(f: &Feature) -> &str {
    f.props.get("thema").and_then(Value::as_str).unwrap_or("onbekend")
}

pub fn themes(f: &Feature) -> impl Iterator<Item = &str> {
    attr(f, imkl::ALL_THEMES).unwrap_or(thema(f)).split(", ")
}

pub fn object(f: &Feature) -> Option<&'static crate::nlcs::Object> {
    let on = |theme| crate::nlcs::klic_object(theme, kind(f));
    let shared = themes(f).skip(1).all(|theme| on(theme).map(|o| o.id) == on(thema(f)).map(|o| o.id));
    on(if shared || !imkl::is_container(kind(f)) { thema(f) } else { imkl::UNKNOWN_THEME })
}

pub fn kind(f: &Feature) -> &str {
    f.props.get("type").and_then(Value::as_str).unwrap_or("")
}

pub fn describe(f: &Feature) -> String {
    let mut parts = Vec::new();
    for key in ["netbeheerder", "materiaal", "diameter", "appurtenanceType"] {
        if let Some(s) = attr(f, key).filter(|s| !s.is_empty()) {
            parts.push(s.to_string());
        }
    }
    parts.join(" · ")
}

pub fn attr<'a>(f: &'a Feature, key: &str) -> Option<&'a str> {
    f.props.get(key).and_then(Value::as_str).or_else(|| f.props.get("bron").and_then(|b| b.get(key)).and_then(Value::as_str))
}

pub fn attributes(f: &Feature) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut add = |k: &str, v: &Value| {
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return,
        };
        if !s.is_empty() {
            out.push((k.to_string(), s));
        }
    };
    for (k, v) in &f.props {
        if k == "bron" {
            if let Some(b) = v.as_object() {
                for (bk, bv) in b {
                    add(bk, bv);
                }
            }
        } else {
            add(k, v);
        }
    }
    out
}

pub fn abbreviation(thema: &str) -> &'static str {
    match thema {
        "laagspanning" => "LS",
        "middenspanning" => "MS",
        "hoogspanning" => "HS",
        "landelijkHoogspanningsnet" => "HS",
        "datatransport" => "D",
        "gasLageDruk" => "G-LD",
        "gasHogeDruk" => "G-HD",
        "water" => "W",
        "warmte" => "WA",
        "rioolVrijverval" => "RI",
        "rioolOnderOverOfOnderdruk" => "RI-P",
        "petrochemie" | "buisleidingGevaarlijkeInhoud" => "CH",
        "wees" => "WEES",
        "overig" => "OVERIG",
        _ => "?",
    }
}

pub fn label(f: &Feature) -> String {
    let operator = attr(f, "netbeheerder").map(short_operator).unwrap_or_default();
    let mut parts: Vec<String> = [abbreviation(thema(f)).to_string(), operator].into_iter().filter(|s| !s.is_empty()).collect();
    if let Some(d) = attr(f, "diameter").filter(|d| states_a_size(d)) {
        parts.push(d.to_string());
    }
    if let Some(m) = attr(f, "materiaal").filter(|m| !m.is_empty() && *m != "onbekend") {
        parts.push(material(m).to_string());
    }
    parts.extend(Some(Condition::of(f).on_the_label()).filter(|s| !s.is_empty()).map(str::to_string));
    parts.join(" ")
}

fn states_a_size(diameter: &str) -> bool {
    diameter.contains(|digit| ('1'..='9').contains(&digit))
}

fn drawn_as_other_before_records(thema: &str) -> bool {
    matches!(abbreviation(thema), "WEES" | "OVERIG" | "?")
}

pub(crate) fn label_before_records(data: &std::collections::BTreeMap<String, String>) -> String {
    let read = |key: &str| data.get(key).map_or("", String::as_str);
    let thema = read("thema");
    let named = Some(abbreviation(thema)).filter(|_| !drawn_as_other_before_records(thema)).unwrap_or_default();
    let operator = distinctive_words(read("netbeheerder")).next().unwrap_or(read("netbeheerder"));
    let made_of = Some(read("materiaal")).filter(|m| *m != "onbekend").map(material).unwrap_or_default();
    [named, operator, read("diameter"), made_of].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(crate) fn object_before_records(thema: &str, kind: &str) -> Option<&'static crate::nlcs::Object> {
    match thema {
        imkl::REQUEST_AREA_THEME => crate::nlcs::object_by_name("ZZ", "GRENS_WERK"),
        _ if drawn_as_other_before_records(thema) => crate::nlcs::object_by_name("KL", if kind == "Appurtenance" { "DATA_HULPSTUK" } else { "DATA_ALGEMEEN" }),
        "rioolVrijverval" | "rioolOnderOverOfOnderdruk" if imkl::is_container(kind) => crate::nlcs::klic_object(thema, ""),
        _ => crate::nlcs::klic_object(thema, kind),
    }
}

fn distinctive_words(name: &str) -> impl Iterator<Item = &str> {
    const SKIPPED: [&str; 9] = ["B.V.", "BV", "N.V.", "NV", "Netbeheer", "Netherlands", "Nederland", "Infra", "Gebroeders"];
    name.split(|c: char| c.is_whitespace() || c == '(').map(|w| w.trim_matches(')')).filter(|w| !w.is_empty() && !SKIPPED.contains(w))
}

fn short_operator(name: &str) -> String {
    let sorts = ["Gemeente", "Waterschap", "Hoogheemraadschap", "Provincie", "Netbeheerder", "Beheerder"];
    let mut words = distinctive_words(name);
    let first = words.next().unwrap_or(name);
    match words.next().filter(|_| sorts.contains(&first)) {
        Some(_) => name.to_string(),
        None => first.to_string(),
    }
}

fn material(code: &str) -> &str {
    match code {
        "castIron" | "grijsGietijzer" => "GIJ",
        "ductileIron" => "NGIJ",
        "steel" => "ST",
        "asbestos-cement" | "asbestosCement" => "AC",
        "concrete" | "reinforcedConcrete" => "BT",
        "polyvinylChloride" | "PVC" | "pvc" => "PVC",
        "polyethylene" | "PE" | "polyetheen" => "PE",
        "highDensityPolyethylene" | "HPE" => "HPE",
        "masonry" => "MW",
        "copper" => "CU",
        "stoneware" => "GRES",
        other => other,
    }
}

impl Area {
    pub fn shape(&self) -> Feature {
        let mut shape = Feature { points: self.points.clone(), lines: self.lines.iter().map(|line| (line.clone(), false)).collect(), ..Feature::default() };
        self.polygons.iter().for_each(|rings| shape.push_area(rings.iter().cloned()));
        shape
    }

    pub fn before_digging(&self) -> String {
        tr_format!("Neem contact op met {} voordat je hier graaft.", "Contact {} before you dig here.", self.owner_in_words())
    }

    pub fn owner_in_words(&self) -> String {
        operator_in_words(&self.owner, &self.operator)
    }

    pub fn demand_in_words(&self) -> String {
        let is_a_number = self.value.is_empty() || self.value.contains(|c: char| c.is_ascii_digit());
        if is_a_number {
            return self.value.clone();
        }
        let mut words = String::new();
        for letter in self.value.chars() {
            if letter.is_uppercase() && !words.is_empty() {
                words.push(' ');
            }
            words.extend(letter.to_lowercase());
        }
        words
    }

    fn whom(&self) -> String {
        let owner = self.owner_in_words();
        if self.contact.is_empty() { owner } else { format!("{owner} ({})", self.contact) }
    }

    fn demanded(&self) -> String {
        let demand = self.demand_in_words();
        match (&self.file, self.explained.is_empty()) {
            (_, false) => self.explained.clone(),
            (Some(path), true) => tr_format!("wat er geëist wordt, staat in de bijlage {}", "what is demanded is in the attachment {}", file_name(path)),
            (None, true) if demand.is_empty() => tr("wat er geëist wordt, staat niet in de levering", "the delivery does not say what is demanded").into(),
            (None, true) if demand != self.value => tr_format!("geëist: {demand}", "demanded: {demand}"),
            (None, true) => tr_format!("eis {demand}; wat die inhoudt, staat niet in de levering", "demand {demand}; the delivery does not say what it means"),
        }
    }
}

fn operator_in_words(name: &str, code: &str) -> String {
    match (name.is_empty() || name == code, code.is_empty()) {
        (false, _) => name.to_owned(),
        (true, false) => tr_format!("de netbeheerder met code {code} (de naam staat niet in de levering)", "the network operator with code {code} (the delivery does not give the name)"),
        (true, true) => tr("de netbeheerder (de naam staat niet in de levering)", "the network operator (the delivery does not give the name)").into(),
    }
}

fn starting_a_sentence(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

pub fn before_digging(areas: &[&Area], each_holds_its_own: bool) -> String {
    let told_here = if each_holds_its_own { 3 } else { usize::MAX };
    let mut demands: Vec<String> = Vec::new();
    for area in areas {
        let demand = starting_a_sentence(&format!("{}: {}", area.whom(), area.demanded().trim_end_matches('.')));
        if !demands.contains(&demand) {
            demands.push(demand);
        }
    }
    if demands.is_empty() {
        return String::new();
    }
    let more = demands.len().saturating_sub(told_here);
    demands.truncate(told_here);
    let mut told = tr_format!(
        " LET OP: gebieden waar een eis voorzorgsmaatregel geldt (rood gearceerd): {}. Neem contact op voordat je daar graaft. {}.",
        " NOTE: areas where a precaution is required (hatched in red): {}. Make contact before you dig there. {}.",
        areas.len(),
        demands.join(". ")
    );
    if more > 0 {
        told.push_str(&tr_format!(" En nog {more} andere eisen: die staan bij het gebied zelf, in de objectgegevens.", " And {more} other demands: they stand with the area itself, in the object data."));
    }
    told
}

impl Attachment {
    pub fn whose_and_what(&self) -> String {
        let kind = match self.kind.as_str() {
            THEME_EV => tr("eis voorzorgsmaatregel", "precaution required"),
            THEME_DETAIL => tr("detailinformatie", "detail information"),
            "algemeen" => tr("algemene bijlage", "general attachment"),
            "nietBetrokken" => tr("niet betrokken", "not involved"),
            other => other,
        };
        let theme = Some(self.thema.as_str()).filter(|thema| !thema.is_empty()).map(theme_label);
        let owner = if self.owner.is_empty() { String::new() } else { operator_in_words(&self.owner, &self.operator) };
        [Some(owner.as_str()), Some(kind), theme].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
    }

    pub fn file_name(&self) -> &str {
        file_name(&self.path)
    }
}

fn file_name(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.strip_prefix("nl.imkl-").and_then(|named| named.split_once('.')).map_or(file, |(_, file)| file)
}

pub fn theme_label(thema: &str) -> &str {
    match thema {
        "laagspanning" => "Laagspanning",
        "middenspanning" => "Middenspanning",
        "hoogspanning" => "Hoogspanning",
        "landelijkHoogspanningsnet" => "Landelijk hoogspanningsnet",
        "datatransport" => "Datatransport",
        "gasLageDruk" => "Gas lage druk",
        "gasHogeDruk" => "Gas hoge druk",
        "water" => "Water",
        "warmte" => "Warmte",
        "rioolVrijverval" => "Riool vrijverval",
        "rioolOnderOverOfOnderdruk" => "Riool onder/overdruk",
        "petrochemie" => "(Petro)chemie",
        "buisleidingGevaarlijkeInhoud" => "Buisleiding gevaarlijke inhoud",
        "wees" => "Wees",
        "overig" => "Overig",
        imkl::REQUEST_AREA_THEME => tr("Gebied van de aanvraag", "Area of the request"),
        imkl::UNKNOWN_THEME => tr("Thema onbekend", "Theme unknown"),
        "eisVoorzorgsmaatregel" => "Eis voorzorgsmaatregel (gebieden)",
        "extraDetailinfo" => "Extra detailinfo",
        other => other,
    }
}
