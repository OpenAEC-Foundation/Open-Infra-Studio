use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

type Dimension = BTreeMap<String, i32>;

const MOST_POWER: i32 = 9;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    symbols: Vec<String>,
    #[serde(default)]
    is: Option<String>,
    #[serde(default = "one")]
    times: f64,
    #[serde(default)]
    offset: f64,
    #[serde(default)]
    prefixes: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    prefixes: BTreeMap<char, f64>,
    units: Vec<Listed>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Size {
    times: f64,
    offset: f64,
    dimension: Dimension,
}

fn one() -> f64 {
    1.0
}

static KNOWN: LazyLock<HashMap<String, Size>> = LazyLock::new(|| {
    let list: List = serde_json::from_str(include_str!("../../assets/units.json")).expect("units.json");
    let mut known: HashMap<String, Size> = HashMap::new();
    for unit in &list.units {
        let first = &unit.symbols[0];
        let base = match unit.is.as_deref() {
            None => Size { times: 1.0, offset: 0.0, dimension: Dimension::from([(first.clone(), 1)]) },
            Some("") => Size { times: 1.0, ..Size::default() },
            Some(others) => compound(others, &known).unwrap_or_else(|| panic!("units.json: {others}")),
        };
        let size = Size { times: base.times * unit.times, offset: unit.offset, dimension: base.dimension };
        for prefix in unit.prefixes.chars() {
            known.insert(format!("{prefix}{first}"), Size { times: list.prefixes[&prefix] * size.times, ..size.clone() });
        }
        known.extend(unit.symbols.iter().map(|symbol| (symbol.clone(), size.clone())));
    }
    known
});

fn plain(text: &str) -> String {
    let text = text.trim().replace(" per ", "/").replace('μ', "µ");
    text.chars().map(|c| match c {
        '⁰' => '0', '¹' => '1', '²' => '2', '³' => '3', '⁴' => '4', '⁻' | '−' => '-',
        '·' | '⋅' | '×' => '*',
        other => other,
    }).collect()
}

fn symbol_ends(text: &str) -> usize {
    let mut open = 0;
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        let within = match c {
            '(' => { open += 1; at > 0 }
            ')' => { open -= 1; open >= 0 }
            '-' => before.is_alphabetic() && text[at + 1..].starts_with(char::is_alphabetic),
            _ => open > 0 || c.is_alphabetic() || matches!(c, '_' | '°' | '%' | '‰' | '\'' | '"' | '$' | '€' | '£'),
        };
        if !within {
            return at;
        }
        before = c;
    }
    text.len()
}

fn power(text: &str) -> Option<(i32, &str)> {
    let marked = text.strip_prefix('^');
    let rest = marked.unwrap_or(text);
    let end = rest.char_indices().find(|(at, c)| !(c.is_ascii_digit() || *at == 0 && *c == '-')).map_or(rest.len(), |(at, _)| at);
    if end == 0 {
        return marked.is_none().then_some((1, text));
    }
    let power: i32 = rest[..end].parse().ok()?;
    (power != 0 && power.abs() <= MOST_POWER).then_some((power, &rest[end..]))
}

fn factors(text: &str, sign: i32, found: &mut Vec<(String, i32)>) -> Option<()> {
    let mut rest = text.trim();
    let mut sign_here = sign;
    let mut divided = false;
    loop {
        if let Some(inner) = rest.strip_prefix('(') {
            let close = inner.find(')')?;
            factors(&inner[..close], sign_here, found)?;
            rest = &inner[close + 1..];
        } else if let Some(after) = rest.strip_prefix('1').filter(|after| !after.starts_with(|c: char| c.is_ascii_digit() || c == '.')) {
            rest = after;
        } else {
            let end = symbol_ends(rest);
            if end == 0 {
                return None;
            }
            let (power, after) = power(&rest[end..])?;
            found.push((rest[..end].to_owned(), sign_here * power));
            rest = after;
        }
        let spaced = rest.starts_with(' ');
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(());
        }
        if let Some(after) = rest.strip_prefix('/') {
            divided = true;
            sign_here = -sign;
            rest = after.trim_start();
        } else if divided {
            return None;
        } else if let Some(after) = rest.strip_prefix('*') {
            rest = after.trim_start();
        } else if !spaced {
            return None;
        }
    }
}

fn compound(text: &str, known: &HashMap<String, Size>) -> Option<Size> {
    if let Some(size) = known.get(text) {
        return Some(size.clone());
    }
    let mut found = Vec::new();
    factors(text, 1, &mut found)?;
    let (mut above, mut below) = (1.0, 1.0);
    let mut dimension = Dimension::new();
    for (symbol, power) in found {
        let size = known.get(&symbol).cloned().unwrap_or_else(|| Size { times: 1.0, offset: 0.0, dimension: Dimension::from([(symbol, 1)]) });
        *if power > 0 { &mut above } else { &mut below } *= size.times.powi(power.abs());
        for (base, of) in size.dimension {
            *dimension.entry(base).or_default() += of * power;
        }
    }
    dimension.retain(|_, power| *power != 0);
    Some(Size { times: above / below, offset: 0.0, dimension })
}

fn fifteen_digits(number: f64) -> f64 {
    format!("{number:.14e}").parse().unwrap_or(number)
}

fn nine_decimals(number: f64) -> f64 {
    (number * 1e9).round() / 1e9
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(from = "String", into = "String")]
pub struct Unit {
    text: String,
    size: Size,
}

pub fn named(word: &str) -> Vec<Unit> {
    let folded = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let word = folded(word);
    let mut symbols: Vec<&String> = KNOWN.keys().filter(|symbol| !word.is_empty() && folded(symbol) == word).collect();
    symbols.sort();
    symbols.into_iter().map(|symbol| Unit::of(symbol)).collect()
}

impl From<String> for Unit {
    fn from(text: String) -> Unit {
        let written = plain(&text);
        let size = compound(&written, &KNOWN).unwrap_or_else(|| Size { times: 1.0, offset: 0.0, dimension: Dimension::from([(written, 1)]) });
        Unit { text, size }
    }
}

impl From<Unit> for String {
    fn from(unit: Unit) -> String {
        unit.text
    }
}

impl std::fmt::Display for Unit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl Unit {
    pub fn of(text: &str) -> Unit {
        Unit::from(text.to_owned())
    }

    pub fn known(text: &str) -> Option<Unit> {
        let unit = Unit::of(text);
        (!text.trim().is_empty() && unit.size.dimension.keys().all(|base| KNOWN.contains_key(base))).then_some(unit)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn to_si(&self) -> f64 {
        self.size.times
    }

    pub fn is_called(&self, text: &str) -> bool {
        self.text.trim().eq_ignore_ascii_case(text.trim())
    }

    pub fn is_a_size(&self) -> bool {
        self.size.offset == 0.0
    }

    pub fn means(&self, other: &Unit) -> bool {
        self.size == other.size
    }

    pub fn converts_to(&self, other: &Unit) -> bool {
        self.size.dimension == other.size.dimension
    }

    pub fn turned_into(&self, other: &Unit, value: f64) -> f64 {
        if self.means(other) {
            value
        } else if self.is_a_size() && other.is_a_size() && other.size.times == 1.0 {
            value * self.size.times
        } else if self.is_a_size() && other.is_a_size() && self.size.times == 1.0 {
            value / other.size.times
        } else if self.is_a_size() && other.is_a_size() {
            value * fifteen_digits(self.size.times / other.size.times)
        } else {
            nine_decimals((value * self.size.times + self.size.offset - other.size.offset) / other.size.times)
        }
    }
}
