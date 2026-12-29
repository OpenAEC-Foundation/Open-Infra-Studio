use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};

use crate::gis::{files, web};
use crate::lang::tr;
use crate::sources::recognise::decoded;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Xml,
    Html,
    Csv,
    Lines,
}

impl Shape {
    pub fn of(text: &str) -> Option<Shape> {
        let start = text.trim_start_matches('\u{feff}').trim_start();
        if start.is_empty() || start.starts_with(['[', '{']) || start.contains('\0') {
            return None;
        }
        if start.starts_with('<') {
            return Some(if web::is_page(start) { Shape::Html } else { Shape::Xml });
        }
        Some(if separator(start, true).is_some() { Shape::Csv } else { Shape::Lines })
    }

    pub fn rows(self, text: &str, address: &str) -> Result<Json, String> {
        let text = text.trim_start_matches('\u{feff}');
        if text.trim_start().starts_with(['[', '{']) && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
            return Err(tr("JSON, laat as weg", "JSON, leave out as").into());
        }
        match self {
            Shape::Xml => {
                let tree = crate::xmldoc::shallow(text)?;
                Ok(element(tree.root_element()))
            }
            Shape::Html => {
                let links = web::anchors(text, address);
                if links.is_empty() {
                    let said = super::forms::readable(text).chars().take(160).collect::<String>();
                    return Err(format!("{} «{said}»", no_links()));
                }
                Ok(links.into_iter().map(|link| {
                    let name = decoded(link.href.split('?').next().unwrap_or_default().rsplit('/').next().unwrap_or_default());
                    let date = [&link.following, &link.before].into_iter().map(|side| crate::things::moment::date_in_list(side))
                        .find(|date| date.contains(['/', '-', '.']) && crate::things::moment::list_date(date).iter().any(Option::is_some)).unwrap_or_default();
                    json!({"href": link.href, "name": name, "text": link.text, "after": link.after, "date": date})
                }).collect())
            }
            Shape::Csv => csv(text),
            Shape::Lines => Ok(text.lines().map(|line| json!({"line": line, "words": line.split_whitespace().collect::<Vec<_>>()})).collect()),
        }
    }
}

fn element(node: roxmltree::Node) -> Json {
    let mut fields = Map::new();
    for child in node.children().filter(|child| child.is_element()) {
        let name = child.tag_name().name();
        let value = match super::techniques::atom::georss_bounds(child) {
            Some(extent) => json!(extent),
            None => element(child),
        };
        match fields.get_mut(name) {
            None => { fields.insert(name.to_owned(), value); }
            Some(Json::Array(list)) => list.push(value),
            Some(one) => { *one = Json::Array(vec![one.take(), value]); }
        }
    }
    for attr in node.attributes() {
        fields.entry(attr.name()).or_insert_with(|| Json::from(attr.value()));
    }
    let text: String = node.children().filter(|child| child.is_text()).filter_map(|child| child.text()).collect();
    if fields.is_empty() {
        return Json::from(text.trim());
    }
    if !text.trim().is_empty() {
        fields.entry("text").or_insert_with(|| Json::from(text.trim()));
    }
    if let Some(extent) = super::techniques::atom::around(node) {
        fields.entry("bbox").or_insert_with(|| json!(extent));
    }
    Json::Object(fields)
}

fn separator(text: &str, steady: bool) -> Option<char> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let head = lines.next()?;
    let count = |line: &str, sep: char| line.split('"').step_by(2).map(|part| part.matches(sep).count()).sum::<usize>();
    [',', ';', '\t', '|'].into_iter().filter_map(|sep| {
        let n = count(head, sep);
        (n > 0 && (!steady || lines.clone().next().is_some_and(|line| count(line, sep) == n))).then_some((n, sep))
    }).max().map(|(_, sep)| sep)
}

fn csv(text: &str) -> Result<Json, String> {
    let sep = separator(text, true).or_else(|| separator(text, false)).unwrap_or(',');
    let mut warnings = Vec::new();
    let mut records = files::csv_records(text, sep, &mut warnings).into_iter();
    if let Some(warning) = warnings.first() {
        return Err(warning.clone());
    }
    let (_, mut names) = records.next().ok_or(tr("CSV zonder kopregel", "CSV without a header"))?;
    let mut seen = BTreeSet::new();
    for (n, name) in names.iter_mut().enumerate() {
        *name = if name.trim().is_empty() { format!("column{}", n + 1) } else { name.trim().to_owned() };
        if !seen.insert(name.clone()) {
            return Err(format!("CSV · «{name}» {}", tr("staat twee keer in de kopregel", "occurs twice in the header")));
        }
    }
    records.map(|(line, fields)| {
        if fields.len() > names.len() {
            return Err(format!("CSV · {} {line} {}", tr("regel", "line"), tr("is langer dan de kopregel", "has more fields than the header")));
        }
        Ok(Json::Object(names.iter().cloned().zip(fields.into_iter().map(Json::from)).collect()))
    }).collect()
}

fn no_links() -> &'static str {
    tr("Geen passende links in de HTML. Een lijst die JavaScript opbouwt kan hier niet worden gelezen. Gebruik het adres van de lijst zelf.",
       "No matching links in the HTML. A list built by JavaScript cannot be read here. Use the address of the list itself.")
}
