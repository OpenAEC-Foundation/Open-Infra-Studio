use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle, LineWeight};

use crate::lang::{tr, DecimalMark};
use crate::nlcs::{self, LayerSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Fout,
    Waarschuwing,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Fout => tr("fout", "error"),
            Severity::Waarschuwing => tr("waarschuwing", "warning"),
            Severity::Info => "info",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    LayerName,
    LayerObject,
    LayerElement,
    LayerColor,
    LayerLineweight,
    LayerLinetype,
    EntityColor,
    EntityLineweight,
    EntityLinetype,
    LayerZero,
    TextHeight,
    EmptyLayer,
}

impl Rule {
    pub fn code(self) -> &'static str {
        match self {
            Rule::LayerName => "L1",
            Rule::LayerObject => "L2",
            Rule::LayerElement => "L3",
            Rule::LayerColor => "L4",
            Rule::LayerLineweight => "L5",
            Rule::LayerLinetype => "L6",
            Rule::EntityColor => "E1",
            Rule::EntityLineweight => "E2",
            Rule::EntityLinetype => "E3",
            Rule::LayerZero => "E4",
            Rule::TextHeight => "E5",
            Rule::EmptyLayer => "L7",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Rule::LayerName => crate::lang::tr("Laagnaam niet volgens NLCS", "Layer name does not follow NLCS"),
            Rule::LayerObject => crate::lang::tr("Object bestaat niet in de hoofdgroep", "Object does not exist in the main group"),
            Rule::LayerElement => crate::lang::tr("Elementtype niet toegestaan voor het object", "Element type is not allowed for the object"),
            Rule::LayerColor => crate::lang::tr("Laagkleur wijkt af van NLCS", "Layer colour differs from NLCS"),
            Rule::LayerLineweight => crate::lang::tr("Laaglijndikte wijkt af van NLCS", "Layer lineweight differs from NLCS"),
            Rule::LayerLinetype => crate::lang::tr("Laaglijntype wijkt af van NLCS", "Layer linetype differs from NLCS"),
            Rule::EntityColor => crate::lang::tr("Kleur van elementen niet DuLaag (ByLayer)", "Entity colour is not ByLayer"),
            Rule::EntityLineweight => crate::lang::tr("Lijndikte van elementen niet DuLaag (ByLayer)", "Entity lineweight is not ByLayer"),
            Rule::EntityLinetype => crate::lang::tr("Lijntype van elementen niet DuLaag (ByLayer)", "Entity linetype is not ByLayer"),
            Rule::LayerZero => crate::lang::tr("Elementen op laag 0", "Entities on layer 0"),
            Rule::TextHeight => crate::lang::tr("Teksthoogte geen NLCS-tekstklasse", "Text height does not match an NLCS text class"),
            Rule::EmptyLayer => crate::lang::tr("Lege NLCS-laag", "Empty NLCS layer"),
        }
    }
    pub fn severity(self) -> Severity {
        match self {
            Rule::LayerName | Rule::LayerObject | Rule::LayerElement | Rule::LayerColor | Rule::LayerLineweight | Rule::LayerLinetype => Severity::Fout,
            Rule::EntityColor | Rule::EntityLineweight | Rule::EntityLinetype | Rule::LayerZero | Rule::TextHeight => Severity::Waarschuwing,
            Rule::EmptyLayer => Severity::Info,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Repair {
    LayerStyle(LayerSpec),
    ByLayer(Vec<Handle>),
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub rule: Rule,
    pub layer: String,
    pub message: String,
    pub handles: Vec<Handle>,
    pub repair: Option<Repair>,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub scale: f64,
    pub unit_factor: f64,
    pub text_heights: bool,
    pub empty_layers: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { scale: 500.0, unit_factor: 1.0, text_heights: true, empty_layers: true }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub layers: usize,
    pub nlcs_layers: usize,
    pub entities: usize,
    pub conform_entities: usize,
    pub pictures: Vec<String>,
}

pub fn applies() -> bool {
    crate::bridge::site().is_none_or(|s| s.region == crate::localisation::Region::Netherlands)
}

pub fn elsewhere() -> &'static str {
    tr("NLCS is de Nederlandse standaard; dit project ligt buiten Nederland en krijgt geen percentage", "NLCS is the Dutch standard; this project lies outside the Netherlands and gets no percentage")
}

pub fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Report {
    pub fn left_out(&self) -> Option<String> {
        (!self.pictures.is_empty()).then(|| format!("{}: {}.", tr("Beelden met hun bijschrift niet meegeteld, want die hebben geen NLCS-laag", "Pictures and their captions left out, as they have no NLCS layer"), self.pictures.join(", ")))
    }

    pub fn count(&self, s: Severity) -> usize {
        self.findings.iter().filter(|f| f.rule.severity() == s).count()
    }
    pub fn score_label(&self) -> String {
        if self.conform_entities >= self.entities {
            "100 %".into()
        } else {
            format!("{:.1} %", (self.score() * 10.0).floor() / 10.0).with_decimal_mark()
        }
    }

    pub fn score(&self) -> f64 {
        if self.entities == 0 { 100.0 } else { self.conform_entities as f64 * 100.0 / self.entities as f64 }
    }
    pub fn by_rule(&self) -> BTreeMap<Rule, Vec<&Finding>> {
        let mut m: BTreeMap<Rule, Vec<&Finding>> = BTreeMap::new();
        for f in &self.findings {
            m.entry(f.rule).or_default().push(f);
        }
        m
    }
    pub fn repairs(&self) -> Vec<&Repair> {
        self.findings.iter().filter_map(|f| f.repair.as_ref()).collect()
    }
}

fn exempt(name: &str) -> bool {
    name == "0" || name.eq_ignore_ascii_case("Defpoints") || name.contains('|')
}

fn color_index(c: &Color) -> Option<u8> {
    match c {
        Color::Index(i) => Some(*i),
        _ => None,
    }
}

fn lineweight_value(l: &LineWeight) -> Option<i16> {
    match l {
        LineWeight::Value(v) => Some(*v),
        _ => None,
    }
}

fn text_height(e: &EntityType) -> Option<f64> {
    match e {
        EntityType::Text(t) => Some(t.height),
        EntityType::MText(t) => Some(t.height),
        _ => None,
    }
}

fn leave_pictures_out(doc: &CadDocument, per_layer: &mut HashMap<String, Vec<&EntityType>>, report: &mut Report) {
    let captions = crate::bridge::picture_captions(doc);
    let is_picture = |e: &EntityType| matches!(e, EntityType::RasterImage(_)) || captions.contains(&e.common().handle);
    for (layer, elements) in per_layer.iter_mut().filter(|(layer, _)| *layer != "0") {
        let before = elements.len();
        if nlcs::parse_layer(layer).is_err() || elements.iter().all(|e| is_picture(e)) {
            elements.retain(|e| !is_picture(e));
        }
        if elements.len() < before {
            report.entities -= before - elements.len();
            report.pictures.push(layer.clone());
        }
    }
    report.pictures.sort();
}

pub(crate) const TEXT_CLASSES: &[f64] = &[1.8, 2.5, 3.0, 3.5, 5.0, 7.0];

pub fn check(doc: &CadDocument, opt: &Options) -> Report {
    let mut report = Report { layers: doc.layers.iter().count(), ..Default::default() };
    let mut per_layer: HashMap<String, Vec<&EntityType>> = HashMap::new();
    for e in doc.model_space_entities() {
        if matches!(e, EntityType::Viewport(_) | EntityType::AttributeDefinition(_)) {
            continue;
        }
        per_layer.entry(e.common().layer.clone()).or_default().push(e);
        report.entities += 1;
    }
    leave_pictures_out(doc, &mut per_layer, &mut report);
    let mut layers: Vec<_> = doc.layers.iter().collect();
    layers.sort_by(|a, b| a.name.cmp(&b.name));
    let paper = opt.scale / 1000.0 * opt.unit_factor;

    for layer in layers {
        let name = layer.name.clone();
        let elements = per_layer.get(&name).map(Vec::as_slice).unwrap_or(&[]);
        let handles = || elements.iter().map(|e| e.common().handle).collect::<Vec<_>>();
        if name == "0" {
            if !elements.is_empty() {
                report.findings.push(Finding { rule: Rule::LayerZero, layer: name, message: crate::lang::tr_format!("{} element(en) op laag 0", "{} element(s) on layer 0", elements.len()), handles: handles(), repair: None });
            }
            continue;
        }
        if elements.is_empty() && report.pictures.contains(&name) {
            continue;
        }
        if exempt(&name) || layer.flags.xref_dependent {
            report.conform_entities += elements.len();
            continue;
        }
        let parsed = match nlcs::parse_layer(&name) {
            Ok(p) => p,
            Err(why) => {
                report.findings.push(Finding { rule: Rule::LayerName, layer: name, message: crate::lang::tr_format!("{why} — {} element(en)", "{why} — {} element(s)", elements.len()), handles: handles(), repair: None });
                continue;
            }
        };
        let Some(obj) = nlcs::object_by_name(&parsed.group, &parsed.object) else {
            report.findings.push(Finding {
                rule: Rule::LayerObject,
                layer: name,
                message: crate::lang::tr_format!("object '{}' staat niet in hoofdgroep {} ({})", "object '{}' is not in main group {} ({})", parsed.object, parsed.group, nlcs::group_name(&parsed.group)),
                handles: handles(),
                repair: None,
            });
            continue;
        };
        report.nlcs_layers += 1;
        let mut layer_ok = true;
        if !nlcs::element_allowed(obj, &parsed.element) {
            layer_ok = false;
            report.findings.push(Finding {
                rule: Rule::LayerElement,
                layer: name.clone(),
                message: crate::lang::tr_format!("element '{}' niet toegestaan; {} kent {} (en T, M, L)", "element '{}' not allowed; {} has {} (and T, M, L)", parsed.element, obj.name, if obj.element.is_empty() { "G" } else { obj.element.as_str() }),
                handles: handles(),
                repair: None,
            });
        }
        let spec = nlcs::layer_of(obj, &parsed, &name);
        let mut style = Vec::new();
        if color_index(&layer.color) != Some(spec.color.max(1)) {
            style.push(Rule::LayerColor);
            report.findings.push(Finding {
                rule: Rule::LayerColor,
                layer: name.clone(),
                message: crate::lang::tr_format!("kleur {} — NLCS {}", "colour {} — NLCS {}", describe_color(&layer.color), spec.color),
                handles: Vec::new(),
                repair: None,
            });
        }
        if let Some(lw) = spec.lineweight {
            if lineweight_value(&layer.line_weight) != Some(lw) {
                style.push(Rule::LayerLineweight);
                report.findings.push(Finding {
                    rule: Rule::LayerLineweight,
                    layer: name.clone(),
                    message: crate::lang::tr_format!("lijndikte {} — NLCS {:.2} mm", "lineweight {} — NLCS {:.2} mm", describe_lineweight(&layer.line_weight), lw as f64 / 100.0),
                    handles: Vec::new(),
                    repair: None,
                });
            }
        }
        if !layer.line_type.eq_ignore_ascii_case(&spec.linetype) {
            style.push(Rule::LayerLinetype);
            report.findings.push(Finding {
                rule: Rule::LayerLinetype,
                layer: name.clone(),
                message: crate::lang::tr_format!("lijntype {} — NLCS {}", "linetype {} — NLCS {}", layer.line_type, spec.linetype),
                handles: Vec::new(),
                repair: None,
            });
        }
        if !style.is_empty() {
            layer_ok = false;
            if let Some(f) = report.findings.iter_mut().rev().find(|f| f.layer == name && style.contains(&f.rule)) {
                f.repair = Some(Repair::LayerStyle(spec.clone()));
            }
        }
        let legend = parsed.group == "AL" && parsed.object == "LEGENDA" && parsed.element == "G";
        let mut colour = Vec::new();
        let mut weight = Vec::new();
        let mut ltype = Vec::new();
        let mut heights = Vec::new();
        let mut entity_bad = 0usize;
        for e in elements {
            let c = e.common();
            let mm = text_height(e).map(|h| h / paper);
            let class = mm.and_then(nlcs::text_class);
            let pen_ok = |col: &Color, lw: &LineWeight| class.is_some_and(|(cc, cl)| color_index(col) == Some(cc) && lineweight_value(lw).is_none_or(|v| v == cl));
            let mut bad = false;
            let sample = legend && crate::tekenblad::is_legend_sample(e);
            if !sample && !matches!(c.color, Color::ByLayer) && !pen_ok(&c.color, &c.line_weight) {
                colour.push(c.handle);
                bad = true;
            }
            if !sample && !matches!(c.line_weight, LineWeight::ByLayer) && !pen_ok(&c.color, &c.line_weight) {
                weight.push(c.handle);
                bad = true;
            }
            if !sample && !(c.linetype.is_empty() || c.linetype.eq_ignore_ascii_case("ByLayer")) && !crate::things::marked_disused(e) {
                ltype.push(c.handle);
                bad = true;
            }
            if opt.text_heights {
                if let Some(mm) = mm {
                    if !TEXT_CLASSES.iter().any(|k| (k - mm).abs() < 0.05) {
                        heights.push((c.handle, mm));
                    }
                }
            }
            if bad {
                entity_bad += 1;
            }
        }
        for (rule, list) in [(Rule::EntityColor, &colour), (Rule::EntityLineweight, &weight), (Rule::EntityLinetype, &ltype)] {
            if !list.is_empty() {
                report.findings.push(Finding {
                    rule,
                    layer: name.clone(),
                    message: crate::lang::tr_format!("{} van {} element(en)", "{} of {} element(s)", list.len(), elements.len()),
                    handles: list.clone(),
                    repair: Some(Repair::ByLayer(list.clone())),
                });
            }
        }
        if !heights.is_empty() {
            let mut sizes: Vec<String> = heights.iter().map(|(_, mm)| format!("{mm:.2}")).collect();
            sizes.sort();
            sizes.dedup();
            report.findings.push(Finding {
                rule: Rule::TextHeight,
                layer: name.clone(),
                message: crate::lang::tr_format!("{} tekst(en) van {} mm op papier bij 1:{} (klassen 1,8 · 2,5 · 3,5 · 5 · 7 mm)", "{} text(s) of {} mm on paper at 1:{} (classes 1.8 · 2.5 · 3.5 · 5 · 7 mm)", heights.len(), sizes.join(" / "), opt.scale),
                handles: heights.iter().map(|(h, _)| *h).collect(),
                repair: None,
            });
        }
        if elements.is_empty() && opt.empty_layers {
            report.findings.push(Finding { rule: Rule::EmptyLayer, layer: name.clone(), message: crate::lang::tr("geen elementen", "no elements").into(), handles: Vec::new(), repair: None });
        }
        if layer_ok {
            report.conform_entities += elements.len() - entity_bad;
        }
    }
    report.findings.sort_by(|a, b| (a.rule, &a.layer).cmp(&(b.rule, &b.layer)));
    report
}

fn describe_color(c: &Color) -> String {
    match c {
        Color::Index(i) => i.to_string(),
        Color::Rgb { r, g, b } => format!("RGB {r},{g},{b}"),
        Color::ByLayer => tr("DuLaag", "ByLayer").into(),
        Color::ByBlock => tr("DuBlok", "ByBlock").into(),
        Color::None => tr("geen", "none").into(),
    }
}

fn describe_lineweight(l: &LineWeight) -> String {
    match l {
        LineWeight::Value(v) => format!("{:.2} mm", *v as f64 / 100.0),
        LineWeight::ByLayer => tr("DuLaag", "ByLayer").into(),
        LineWeight::ByBlock => tr("DuBlok", "ByBlock").into(),
        LineWeight::Default => tr("standaard", "default").into(),
    }
}

pub fn repair(doc: &CadDocument, repairs: &[&Repair]) -> Result<String, String> {
    let mut layers = 0;
    let mut wanted: std::collections::HashSet<Handle> = std::collections::HashSet::new();
    for r in repairs {
        match r {
            Repair::LayerStyle(spec) => {
                crate::bridge::restyle_layer(spec)?;
                layers += 1;
            }
            Repair::ByLayer(h) => wanted.extend(h.iter().copied()),
        }
    }
    let mut changed: Vec<EntityType> = Vec::new();
    for e in doc.model_space_entities() {
        if wanted.contains(&e.common().handle) {
            let mut e = e.clone();
            let c = e.common_mut();
            c.color = Color::ByLayer;
            c.line_weight = LineWeight::ByLayer;
            c.linetype = String::new();
            changed.push(e);
        }
    }
    let n = crate::bridge::update_entities(crate::lang::tr("NLCS: elementen DuLaag", "NLCS: elements ByLayer"), changed)?;
    Ok(crate::lang::tr_format!("NLCS hersteld: {layers} laag/lagen kregen de NLCS-kleur, -lijndikte en -lijntype; {n} element(en) staan nu op DuLaag.", "NLCS repaired: {layers} layer(s) got the NLCS colour, line weight and line type; {n} element(s) are ByLayer now."))
}

pub fn markdown(r: &Report, drawing: &str, opt: &Options) -> String {
    let outcome = if applies() { crate::lang::tr_format!("**{} conform**", "**{} compliant**", r.score_label()) } else { elsewhere().to_string() };
    let faults = counted(r.count(Severity::Fout), tr("fout", "error"), tr("fouten", "errors"));
    let warnings = counted(r.count(Severity::Waarschuwing), tr("waarschuwing", "warning"), tr("waarschuwingen", "warnings"));
    let notes = counted(r.count(Severity::Info), tr("melding", "note"), tr("meldingen", "notes"));
    let mut md = crate::lang::tr_format!(
        "# NLCS-controle — {drawing}\n\nNLCS 5.02, tekstklassen bij 1:{}. {} lagen ({} NLCS), {} elementen; {outcome}. {faults}, {warnings}, {notes}.\n\n",
        "# NLCS check — {drawing}\n\nNLCS 5.02, text classes at 1:{}. {} layers ({} NLCS), {} elements; {outcome}. {faults}, {warnings}, {notes}.\n\n",
        opt.scale,
        r.layers,
        r.nlcs_layers,
        r.entities
    );
    if let Some(pictures) = r.left_out() {
        md.push_str(&format!("{pictures}\n\n"));
    }
    for (rule, list) in r.by_rule() {
        md.push_str(&format!("## {} {} ({}, {}×)\n\n| {} | {} |\n|---|---|\n", rule.code(), rule.title(), rule.severity().label(), list.len(), tr("laag", "layer"), tr("melding", "finding")));
        for f in list {
            md.push_str(&format!("| `{}` | {} |\n", f.layer, f.message.replace('|', "/")));
        }
        md.push('\n');
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::{tables::Layer, Line, Text, Vector3};

    fn layer(doc: &mut CadDocument, name: &str, color: u8, lw: i16, lt: &str) {
        let mut l = Layer::new(name);
        l.color = Color::Index(color);
        l.line_weight = LineWeight::Value(lw);
        l.line_type = lt.into();
        let _ = doc.layers.add(l);
    }

    fn line(doc: &mut CadDocument, layer: &str, color: Color) {
        let mut e = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0)));
        e.common_mut().layer = layer.into();
        e.common_mut().color = color;
        let _ = doc.add_entity(e);
    }

    #[test]
    fn finds_and_repairs() {
        let mut doc = CadDocument::new();
        let good = nlcs::layer(nlcs::object_by_name("VH", "GESLOTENVERHARDING_ASFALT").unwrap(), nlcs::Status::B, "XX", nlcs::Element::G);
        layer(&mut doc, &good.name, good.color, good.lineweight.unwrap(), &good.linetype);
        line(&mut doc, &good.name, Color::ByLayer);
        layer(&mut doc, "B-XX-VH-OPENVERHARDING-G", 1, 18, "CONTINUOUS");
        line(&mut doc, "B-XX-VH-OPENVERHARDING-G", Color::Index(3));
        layer(&mut doc, "WEGEN", 7, 25, "CONTINUOUS");
        line(&mut doc, "WEGEN", Color::ByLayer);
        layer(&mut doc, "B-XX-VH-BESTAATNIET-G", 7, 25, "CONTINUOUS");
        layer(&mut doc, "B-XX-VH-GESLOTENVERHARDING_ASFALT-Q", 7, 25, "CONTINUOUS");
        line(&mut doc, "0", Color::ByLayer);
        for (h, c) in [(1.25, Color::Index(7)), (2.0, Color::ByLayer)] {
            let mut t = EntityType::Text(Text::with_value("x", Vector3::new(0.0, 0.0, 0.0)).with_height(h));
            t.common_mut().layer = good.name.clone();
            t.common_mut().color = c;
            if h == 1.25 {
                t.common_mut().line_weight = LineWeight::Value(25);
            }
            let _ = doc.add_entity(t);
        }
        let r = check(&doc, &Options::default());
        let rules: Vec<Rule> = r.findings.iter().map(|f| f.rule).collect();
        for expected in [Rule::LayerName, Rule::LayerObject, Rule::LayerElement, Rule::LayerColor, Rule::EntityColor, Rule::LayerZero, Rule::TextHeight] {
            assert!(rules.contains(&expected), "{expected:?} ontbreekt in {rules:?}");
        }
        assert!(r.findings.iter().filter(|f| f.layer == good.name).all(|f| f.rule == Rule::TextHeight), "{:?}", r.findings);
        assert!(r.repairs().iter().any(|x| matches!(x, Repair::LayerStyle(s) if s.name == "B-XX-VH-OPENVERHARDING-G")));
        assert!(r.repairs().iter().any(|x| matches!(x, Repair::ByLayer(h) if h.len() == 1)));
        assert!(r.score() < 100.0 && r.score() > 0.0);
        assert!(markdown(&r, "test.dwg", &Options::default()).contains(crate::lang::tr("L4 Laagkleur", "L4 Layer colour")));
    }

    #[test]
    fn legend_samples_keep_the_pen_of_their_layer() {
        let mut doc = CadDocument::new();
        let legend = nlcs::layer(nlcs::object_by_name("AL", "LEGENDA").unwrap(), nlcs::Status::B, "XX", nlcs::Element::G);
        layer(&mut doc, &legend.name, legend.color, legend.lineweight.unwrap(), &legend.linetype);
        let mut sample = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0)));
        let c = sample.common_mut();
        c.layer = legend.name.clone();
        c.color = Color::Index(10);
        c.line_weight = LineWeight::Value(18);
        c.linetype = "AM-AS-SO".into();
        let stroke = sample.clone();
        sample.common_mut().extended_data.add_record(crate::bridge::object_data([("bron", "tekenblad".to_string())]));
        let _ = doc.add_entity(sample.clone());
        let stroke = doc.add_entity(stroke).unwrap();
        let mut text = EntityType::Text(Text::with_value("LEGENDA", Vector3::new(0.0, 0.0, 0.0)).with_height(2.0));
        text.common_mut().layer = legend.name.clone();
        let _ = doc.add_entity(text);
        let road = nlcs::layer(nlcs::object_by_name("VH", "GESLOTENVERHARDING_ASFALT").unwrap(), nlcs::Status::B, "XX", nlcs::Element::G);
        layer(&mut doc, &road.name, road.color, road.lineweight.unwrap(), &road.linetype);
        sample.common_mut().layer = road.name.clone();
        let _ = doc.add_entity(sample);
        let r = check(&doc, &Options::default());
        let on = |name: &str| -> Vec<(Rule, Vec<Handle>)> { r.findings.iter().filter(|f| f.layer == name).map(|f| (f.rule, f.handles.clone())).collect() };
        let legend_rules: Vec<Rule> = on(&legend.name).into_iter().map(|(rule, _)| rule).collect();
        assert_eq!(legend_rules, [Rule::EntityColor, Rule::EntityLineweight, Rule::EntityLinetype, Rule::TextHeight], "{:?}", r.findings);
        assert!(on(&legend.name)[..3].iter().all(|(_, handles)| handles == &[stroke]), "only the unmarked stroke: {:?}", r.findings);
        let on_road: Vec<Rule> = on(&road.name).into_iter().map(|(rule, _)| rule).collect();
        assert_eq!(on_road, [Rule::EntityColor, Rule::EntityLineweight, Rule::EntityLinetype]);
    }
}
