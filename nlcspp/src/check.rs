use crate::model::{model, Field};
use crate::xml::{Delivery, Geom, Object};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Dutch,
    English,
}

macro_rules! say {
    ($language:expr, $dutch:literal, $english:literal $(, $args:expr)* $(,)?) => {
        match $language {
            Language::Dutch => format!($dutch $(, $args)*),
            Language::English => format!($english $(, $args)*),
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Fout,
    Waarschuwing,
    Informerend,
}

impl Level {
    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Level::Fout, Language::Dutch) => "Fout",
            (Level::Fout, Language::English) => "Error",
            (Level::Waarschuwing, Language::Dutch) => "Waarschuwing",
            (Level::Waarschuwing, Language::English) => "Warning",
            (Level::Informerend, Language::Dutch) => "Informerend",
            (Level::Informerend, Language::English) => "Information",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub level: Level,
    pub object: String,
    pub field: String,
    pub message: String,
}

fn label(o: &Object) -> String {
    match o.get("Handle").or_else(|| o.get("ID")) {
        Some(h) => format!("{} {h}", o.kind),
        None => o.kind.clone(),
    }
}

fn value_ok(kind: &str, v: &str) -> bool {
    match kind {
        "integer" | "int" | "long" | "nonNegativeInteger" | "positiveInteger" => v.parse::<i64>().is_ok(),
        "decimal" | "double" | "float" => v.replace(',', ".").parse::<f64>().is_ok() && !v.contains(','),
        "date" => v.len() == 10 && v.as_bytes()[4] == b'-' && v.as_bytes()[7] == b'-' && v[..4].parse::<u32>().is_ok(),
        "dateTime" => v.len() >= 19 && v.as_bytes()[10] == b'T',
        "boolean" => matches!(v, "true" | "false" | "1" | "0"),
        _ => true,
    }
}

fn check_fields(o: &Object, fields: &[Field], operator: Option<&str>, language: Language, out: &mut Vec<Finding>) {
    let m = model();
    let who = label(o);
    let mut add = |level, field: &str, message: String| out.push(Finding { level, object: who.clone(), field: field.to_string(), message });
    for f in fields {
        if f.kind == "geometry" {
            if f.required && o.geom.is_none() {
                add(Level::Fout, &f.name, say!(language, "geometrie ontbreekt", "geometry missing"));
            }
            continue;
        }
        if f.name == "ID" {
            continue;
        }
        let Some(v) = o.get(&f.name) else {
            if f.required {
                add(Level::Fout, &f.name, say!(language, "verplicht veld ontbreekt", "required field missing"));
            }
            continue;
        };
        if let Some(max) = f.max_length {
            if v.chars().count() > max {
                add(Level::Fout, &f.name, say!(language, "{} tekens, hooguit {max}", "{} characters, at most {max}", v.chars().count()));
            }
        }
        if let Some(list) = &f.list {
            match m.list(operator, list) {
                Some(values) if !values.iter().any(|x| x == v) => {
                    let near: Vec<&String> = values.iter().filter(|x| x.eq_ignore_ascii_case(v)).collect();
                    let hint = match near.first() {
                        Some(n) => say!(language, " (bedoeld: \"{n}\"?)", " (did you mean \"{n}\"?)"),
                        None => String::new(),
                    };
                    add(Level::Fout, &f.name, say!(language, "\"{v}\" staat niet in keuzelijst {list}{}{hint}", "\"{v}\" is not in code list {list}{}{hint}", operator.map(|o| say!(language, " van {o}", " of {o}")).unwrap_or_default()));
                }
                None => add(Level::Informerend, &f.name, say!(language, "keuzelijst {list} is leeg voor deze netbeheerder; \"{v}\" niet getoetst", "code list {list} is empty for this network operator; \"{v}\" not checked")),
                _ => {}
            }
        }
        if let Some(values) = &f.values {
            if !values.iter().any(|x| x == v) {
                add(Level::Fout, &f.name, say!(language, "\"{v}\" is geen toegestane waarde ({})", "\"{v}\" is not an allowed value ({})", values.join(", ")));
            }
        }
        if !value_ok(&f.kind, v) {
            add(Level::Fout, &f.name, say!(language, "\"{v}\" is geen {}", "\"{v}\" is not of type {}", f.kind));
        }
    }
    for (k, _) in &o.attrs {
        if !fields.iter().any(|f| &f.name == k) {
            add(Level::Waarschuwing, k, say!(language, "veld bestaat niet in NLCS++ V12.1 en wordt niet geleverd", "field does not exist in NLCS++ V12.1 and is not delivered"));
        }
    }
}

fn geometry_ok(kind: Option<&str>, g: &Geom) -> bool {
    match (kind, g) {
        (Some("point" | "multipoint"), Geom::Point(_)) => true,
        (Some("curve" | "multicurve"), Geom::Line(_)) => true,
        (Some("surface" | "multisurface"), Geom::Polygon(_)) => true,
        (Some("any") | None, _) => true,
        _ => false,
    }
}

pub fn check(d: &Delivery, operator: Option<&str>, language: Language) -> Vec<Finding> {
    let m = model();
    let mut out = Vec::new();
    match &d.project {
        Some(p) => check_fields(p, &m.project, operator, language, &mut out),
        None => out.push(Finding { level: Level::Fout, object: "AprojectReferentie".into(), field: String::new(), message: say!(language, "projectreferentie ontbreekt (verplicht in V12 en V12.1)", "project reference missing (required in V12 and V12.1)") }),
    }
    for o in &d.objects {
        let Some(def) = m.object(&o.kind) else {
            out.push(Finding { level: Level::Fout, object: label(o), field: String::new(), message: say!(language, "onbekend objecttype {}", "unknown object type {}", o.kind) });
            continue;
        };
        check_fields(o, &def.velden, operator, language, &mut out);
        if let Some(g) = &o.geom {
            if !geometry_ok(def.geometrie.as_deref(), g) {
                out.push(Finding { level: Level::Fout, object: label(o), field: "Geometry".into(), message: say!(language, "verkeerde geometrie: {} verwacht", "wrong geometry: {} expected", def.geometrie.as_deref().unwrap_or("?")) });
            }
        }
        if matches!(o.get("Status"), Some("BESTAAND" | "REVISIE" | "VERWIJDERD")) && o.get("GisId").is_none() {
            out.push(Finding { level: Level::Fout, object: label(o), field: "GisId".into(), message: say!(language, "GisId ontbreekt bij een object met status BESTAAND, REVISIE of VERWIJDERD (regel R.5 van de netbeheerders)", "GisId missing on an object with status BESTAAND, REVISIE or VERWIJDERD (rule R.5 of the network operators)") });
        }
    }
    out.sort_by(|a, b| a.level.cmp(&b.level).then(a.object.cmp(&b.object)));
    out
}

pub fn check_layer(o: &Object, layer: &str, operator: Option<&str>, language: Language) -> Option<Finding> {
    let want = crate::layer::for_object(o, operator)?;
    (!want.eq_ignore_ascii_case(layer)).then(|| Finding { level: Level::Waarschuwing, object: label(o), field: say!(language, "laag", "layer"), message: say!(language, "ligt op {layer}, de attributen horen bij {want}", "lies on {layer}, the attributes belong to {want}") })
}

pub fn counts(f: &[Finding]) -> (usize, usize, usize) {
    f.iter().fold((0, 0, 0), |(a, b, c), x| match x.level {
        Level::Fout => (a + 1, b, c),
        Level::Waarschuwing => (a, b + 1, c),
        Level::Informerend => (a, b, c + 1),
    })
}

pub fn markdown(f: &[Finding], title: &str, language: Language) -> String {
    let (a, b, c) = counts(f);
    let mut s = say!(
        language,
        "# NLCS++-controle: {title}\n\n{a} fout(en), {b} waarschuwing(en), {c} informerend.\n\n| Niveau | Object | Veld | Bevinding |\n|---|---|---|---|\n",
        "# NLCS++ check: {title}\n\n{a} error(s), {b} warning(s), {c} for information.\n\n| Level | Object | Field | Finding |\n|---|---|---|---|\n"
    );
    for x in f {
        s.push_str(&format!("| {} | {} | {} | {} |\n", x.level.label(language), x.object, x.field, x.message.replace('|', "/")));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::read;

    #[test]
    fn levels() {
        let x = r#"<NLCSnetbeheerEnexis xmlns:gml="http://www.opengis.net/gml/3.2" xmlns="NS">
  <LSkabel><Handle>1</Handle><Uitvoering>9x999Zz</Uitvoering><Status>BESTAAND</Status><Bedrijfstoestand>IN BEDRIJF</Bedrijfstoestand><Kleur>rood</Kleur><DatumAanleg>10-10-2023</DatumAanleg>
    <Geometry><gml:Point srsName="EPSG:28992"><gml:pos>1 2</gml:pos></gml:Point></Geometry></LSkabel>
  <LSmof><Handle>2</Handle><Status>NIEUW</Status></LSmof>
  <Robot><Handle>3</Handle></Robot>
</NLCSnetbeheerEnexis>"#;
        let d = read(x).unwrap();
        let f = check(&d, d.operator.as_deref(), Language::Dutch);
        let has = |level, obj: &str, field: &str| f.iter().any(|x| x.level == level && x.object == obj && x.field == field);
        assert!(has(Level::Fout, "AprojectReferentie", ""));
        assert!(has(Level::Fout, "LSkabel 1", "Uitvoering"), "{f:#?}");
        assert!(has(Level::Fout, "LSkabel 1", "DatumAanleg"));
        assert!(has(Level::Fout, "LSkabel 1", "Geometry"), "a point for a cable");
        assert!(has(Level::Waarschuwing, "LSkabel 1", "Kleur"));
        assert!(has(Level::Fout, "LSkabel 1", "GisId"), "rule R.5");
        assert!(has(Level::Fout, "LSmof 2", "Bedrijfstoestand"));
        assert!(has(Level::Fout, "LSmof 2", "Geometry"));
        assert!(has(Level::Fout, "Robot 3", ""));
        assert_eq!(f[0].level, Level::Fout);
        assert!(markdown(&f, "test", Language::Dutch).contains("| Fout | LSkabel 1 | Uitvoering |"));
    }
}
