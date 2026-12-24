use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value as Json};

use crate::lang::tr;
use crate::sources::form::{Expectation, Expected, Form, PointRow, Row};
use crate::things::issue::sha256;
use crate::things::record::Value;

const SPELLING: &str = "sha256-1:";
pub const SHAPE: &str = r#"{"values": [{"id": …, "property": …, "equals": …}], "measured": [{"claim": "properties.height.unit", "round": "first", "rows": […]}]}"#;
pub const AROUND: i64 = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    values: Vec<Known>,
    #[serde(default)]
    measured: Vec<KnownRows>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Known {
    #[serde(default)]
    layer: Option<String>,
    id: String,
    property: String,
    equals: Expectation,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Round {
    First,
    Repeated,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KnownRows {
    #[serde(default)]
    layer: Option<String>,
    claim: String,
    round: Round,
    #[serde(default)]
    rows: Vec<Row>,
    #[serde(default)]
    points: Vec<PointRow>,
}

pub struct Filled {
    pub form: Form,
    rows: Vec<(String, String)>,
}

impl Filled {
    pub fn write_digests(&self, document: &mut Json, values: String) {
        document["check"]["expect"]["digest"] = json!(values);
        for (at, rows) in &self.rows {
            if let Some(measurement) = document.pointer_mut(at) {
                measurement["rows_digest"] = json!(rows);
            }
        }
    }
}

fn fill_values(form: &mut Form, known: Vec<Known>) -> Result<(), String> {
    let first = form.layers.first().map(|l| l.name.clone()).unwrap_or_default();
    let layer_of = |layer: &Option<String>| layer.clone().unwrap_or_else(|| first.clone());
    let mut unused: BTreeSet<usize> = (0..known.len()).collect();
    for expected in form.check.iter_mut().flat_map(|c| &mut c.expect.values) {
        let same = |k: &Known| layer_of(&k.layer) == layer_of(&expected.layer) && k.id == expected.id && k.property == expected.property;
        let found: Vec<usize> = known.iter().enumerate().filter(|(_, k)| same(k)).map(|(at, _)| at).collect();
        let [at] = found[..] else {
            return Err(format!("{} · {} · {}", expected.id, expected.property, tr("staat niet precies één keer in het bestand met waarden", "is not in the file of values exactly once")));
        };
        unused.remove(&at);
        expected.equals = Some(known[at].equals.clone());
    }
    match unused.first() {
        Some(at) => Err(format!("{} · {} · {}", known[*at].id, known[*at].property, tr("staat wel in het bestand met waarden, maar niet in het formulier", "is in the file of values, but not in the form"))),
        None => Ok(()),
    }
}

fn fill_rows(form: &mut Form, known: Vec<KnownRows>) -> Result<Vec<(String, String)>, String> {
    let layers = form.layers.iter_mut().enumerate().filter_map(|(at, layer)| Some((format!("/layers/{at}/meaning"), Some(layer.name.clone()), layer.meaning.as_mut()?)));
    let meanings = layers.chain(form.meaning.as_mut().map(|m| ("/meaning".to_owned(), None, m)));
    let mut unused: BTreeSet<usize> = (0..known.len()).collect();
    let mut digests = Vec::new();
    for (base, layer, meaning) in meanings {
        for (claim, evidence) in &mut meaning.evidence {
            let Some(measured) = evidence.measured.as_deref_mut() else { continue };
            for (round, name, measurement) in [(Round::First, "first", Some(&mut measured.first)), (Round::Repeated, "repeated", measured.repeated.as_mut())] {
                let Some(measurement) = measurement else { continue };
                match known.iter().position(|k| k.claim == *claim && k.round == round && (k.layer.is_none() || k.layer == layer)) {
                    Some(at) => {
                        unused.remove(&at);
                        measurement.rows = known[at].rows.clone();
                        measurement.points = known[at].points.clone();
                        measurement.rows_digest = None;
                        let rows = measurement.rows.iter().map(|r| json!(r)).chain(measurement.points.iter().map(|p| json!(p)));
                        digests.push((format!("{base}/evidence/{claim}/measured/{name}"), digest(&rows.map(|r| r.to_string()).collect::<Vec<_>>())));
                    }
                    None if measurement.rows_digest.is_some() || measurement.expect.is_some() && measurement.rows.is_empty() && measurement.points.is_empty() => return Err(format!("{claim} · {name} · {}", tr("de rijen van deze meting staan niet in het bestand", "the rows of this measurement are not in the file"))),
                    None => {}
                }
            }
        }
    }
    match unused.first() {
        Some(at) => Err(format!("{} · {}", known[*at].claim, tr("staat wel in het bestand, maar is geen gemeten bewering van het formulier", "is in the file, but is no measured claim of the form"))),
        None => Ok(digests),
    }
}

pub fn with_values(form: &Form, file: &str) -> Result<Filled, String> {
    let path = Path::new(file).canonicalize().map_err(|e| format!("{file} · {e}"))?;
    if path.ancestors().any(|folder| folder.join(".git").exists()) {
        return Err(format!("{} · {}", path.display(), tr("ligt in een git-map. Deze waarden mogen we niet verspreiden: leg het bestand ergens daarbuiten", "lies in a git folder. We may not hand these values on: put the file somewhere outside it")));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{} · {e}", path.display()))?;
    let seen: Seen = serde_json::from_str(&text).map_err(|e| format!("{} · {e} · {SHAPE}", path.display()))?;
    let mut form = form.clone();
    fill_values(&mut form, seen.values)?;
    for check in &mut form.check {
        check.expect.digest = None;
    }
    let rows = fill_rows(&mut form, seen.measured)?;
    Ok(Filled { form, rows })
}

pub fn spelled(value: &Value) -> Json {
    match value {
        Value::Number(n) => json!(n),
        Value::Elevation(e) => json!({"metres": e.metres(), "datum": e.datum()}),
        Value::Text(t) | Value::Term(t) => json!(t),
        Value::Table(rows) => json!(rows),
        Value::Unknown(reason) => json!({"unknown": reason}),
    }
}

pub fn line(layer: &str, expected: &Expected, value: Json, place: Json) -> String {
    json!([layer, expected.id, expected.property, value, place]).to_string()
}

pub fn digest(seen: &[String]) -> String {
    let mut lines: Vec<&str> = seen.iter().map(String::as_str).collect();
    lines.sort_unstable();
    format!("{SPELLING}{}", sha256(lines.join("\n").as_bytes()))
}

pub fn is_digest(text: &str) -> bool {
    text.strip_prefix(SPELLING).is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

pub fn different() -> String {
    tr("De waarden zijn anders dan de controleur ze zag. Dat kan twee dingen betekenen: de leverancier heeft een object veranderd, of het programma leest het nu anders. Wie het bestand met waarden heeft, kan met VALUES=<bestand> zien welk van de twee.",
        "The values are different from what the checker saw. That can mean two things: the supplier changed an object, or the program reads it differently now. Whoever has the file of values can see which with VALUES=<file>.").into()
}
