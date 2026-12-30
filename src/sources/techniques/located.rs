use std::collections::{BTreeMap, BTreeSet};

use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Fault, Server};
use crate::sources::find::{Finder, Found};
use crate::sources::form::Form;

const MOST_FILES: i64 = 400;

pub enum Locator {
    File(String),
    Pattern { template: String, otherwise: Vec<(String, String)>, span: f64, origin: [f64; 2], index: Option<Index>, is_wanted: fn(&str) -> bool },
    Found(Finder),
}

impl Locator {
    pub fn stated(form: &Form, crs: &str, is_wanted: fn(&str) -> bool) -> Result<Option<Locator>, Fault> {
        let url = &form.url;
        if !form.find.is_empty() {
            if crs.is_empty() {
                return Err(Fault::Failed(format!("crs · {}", tr("het stelsel van de bestanden", "the CRS of the files"))));
            }
            return Ok(Some(Locator::Found(Finder::stated(form, crs))));
        }
        if !patterned(url) {
            return Ok(None);
        }
        let span = form.tiles.as_ref().and_then(|t| t.span).filter(|s| *s > 0.0).ok_or_else(|| Fault::Failed(format!("tiles.span · {}", tr("de breedte van één bestand in het stelsel van crs, bij een adres met {west}/{south}", "the width of one file in the CRS of crs, with an address holding {west}/{south}"))))?;
        if form.crs.is_none() {
            return Err(Fault::Failed(format!("crs · {}", tr("het stelsel waarin {west} en {south} staan", "the CRS {west} and {south} are given in"))));
        }
        let otherwise: Vec<(String, String)> = form.tiles.iter().flat_map(|t| &t.otherwise).map(|other| (other.name.clone(), other.url.clone())).collect();
        for address in std::iter::once(url).chain(otherwise.iter().map(|(_, url)| url)) {
            if let Some((_, unknown)) = fill(address, 0.0, 0.0, span).split_once('{') {
                return Err(Fault::Failed(format!("url · «{{{unknown}» · {}", tr("ken ik niet; geef {west}, {south}, {east} of {north}, zo nodig als {west:/1000}", "is not known; give {west}, {south}, {east} or {north}, if need be as {west:/1000}"))));
            }
        }
        let index = form.tiles.as_ref().and_then(|t| t.index.clone()).map(|url| Index { url, names: None, without: Vec::new(), older: BTreeSet::new() });
        let origin = form.tiles.as_ref().and_then(|t| t.origin).unwrap_or_default();
        Ok(Some(Locator::Pattern { template: url.clone(), otherwise, span, origin, index, is_wanted }))
    }

    pub fn not_listed(&self) -> Vec<String> {
        if let Locator::Pattern { index: Some(index), .. } = self { index.without.clone() } else { Vec::new() }
    }

    pub fn older_editions(self) -> Vec<String> {
        if let Locator::Pattern { index: Some(index), .. } = self { index.older.into_iter().collect() } else { Vec::new() }
    }

    pub fn places(&mut self, server: &Server, b: [f64; 4]) -> Result<Vec<Found>, Fault> {
        match self {
            Locator::File(url) => Ok(vec![Found::at(url.clone(), Vec::new())]),
            Locator::Found(finder) => finder.touching(server, b),
            Locator::Pattern { template, otherwise, span, origin, index, is_wanted } => {
                let (span, [x0, y0]) = (*span, *origin);
                let numbers = |from: f64, to: f64| {
                    let first = (from / span).floor() as i64;
                    first..=((to / span).ceil() as i64 - 1).max(first)
                };
                let (columns, rows) = (numbers(b[0] - x0, b[2] - x0), numbers(b[1] - y0, b[3] - y0));
                let count = (columns.end() - columns.start() + 1) * (rows.end() - rows.start() + 1);
                if count > MOST_FILES {
                    return Err(Fault::Failed(format!("{count} {}", tr("bestanden is te veel voor één keer", "files is too many at once"))));
                }
                let mut places = Vec::new();
                for j in rows {
                    for i in columns.clone() {
                        let (west, south) = (x0 + i as f64 * span, y0 + j as f64 * span);
                        let filled = |template: &str| fill(template, west, south, span);
                        let here = |url: String, otherwise| Found::at(url, otherwise).filling([west, south, west + span, south + span]);
                        match index {
                            Some(index) => places.extend(index.find(server, &filled(template), *is_wanted)?.into_iter().map(|url| here(url, Vec::new()))),
                            None => places.push(here(filled(template), otherwise.iter().map(|(name, other)| (name.clone(), filled(other))).collect())),
                        }
                    }
                }
                Ok(places)
            }
        }
    }
}

pub struct Index {
    url: String,
    names: Option<Vec<String>>,
    without: Vec<String>,
    older: BTreeSet<String>,
}

impl Index {
    fn find(&mut self, server: &Server, pattern: &str, is_wanted: fn(&str) -> bool) -> Result<Vec<String>, Fault> {
        let names = match &mut self.names {
            Some(names) => names,
            unread => {
                let text = http::decode_text(server.get(&self.url)?.body);
                let mut names: Vec<String> = text.split(|c: char| c.is_whitespace() || "\"'<>/=,;".contains(c)).filter(|n| is_wanted(n)).map(str::to_owned).collect();
                names.sort_unstable();
                names.dedup();
                unread.insert(names)
            }
        };
        let (folder, name) = pattern.rsplit_once('/').unwrap_or(("", pattern));
        let (start, end) = name.split_once('*').unwrap_or((name, ""));
        let from = names.partition_point(|n| n.as_str() < start);
        let mut found: Vec<_> = names[from..].iter().take_while(|n| n.starts_with(start))
            .filter(|n| n.len() >= start.len() + end.len() && n.ends_with(end))
            .map(String::as_str).collect();
        if found.is_empty() {
            self.without.push(name.to_owned());
        }
        if server.form.technique == "file" && found.len() > 1 {
            let mut newest = BTreeMap::new();
            for file in found {
                let (before, after, version) = crate::sources::catalogue::edition_of(file, start.len() + 1)
                    .filter(|(before, _, _)| before.len() < file.len() - end.len())
                    .unwrap_or((file, "", String::new()));
                let key = (before, after);
                if let Some((latest, chosen)) = newest.get(&key) {
                    if version <= *latest {
                        self.older.insert(file.to_owned());
                        continue;
                    }
                    self.older.insert(String::from(*chosen));
                }
                newest.insert(key, (version, file));
            }
            found = newest.into_values().map(|(_, file)| file).collect();
        }
        Ok(found.into_iter().rev().map(|n| format!("{folder}/{n}")).collect())
    }
}

fn edge(spec: &str, value: f64) -> String {
    let (spec, divisor) = spec.split_once('/').map_or((spec, 1.0), |(s, d)| (s, d.parse().unwrap_or(1.0)));
    let value = value / divisor;
    let letters: String = spec.chars().take_while(char::is_ascii_alphabetic).collect();
    let width: usize = spec[letters.len()..].parse().unwrap_or(0);
    let hemisphere = match letters.as_str() {
        "ns" | "NS" | "ew" | "EW" => {
            let mut l = letters.chars();
            let (positive, negative) = (l.next().unwrap_or('n'), l.next().unwrap_or('s'));
            Some(if value >= 0.0 { positive } else { negative })
        }
        _ => None,
    };
    let magnitude = if hemisphere.is_some() { value.abs() } else { value };
    let number = if (magnitude - magnitude.round()).abs() < 1e-9 { format!("{:0width$}", magnitude.round() as i64, width = width) } else { format!("{magnitude}") };
    format!("{}{number}", hemisphere.map(String::from).unwrap_or_default())
}

pub fn fill(template: &str, west: f64, south: f64, span: f64) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else { break };
        let inner = &rest[open + 1..open + close];
        let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
        let value = match name {
            "west" => Some(west),
            "south" => Some(south),
            "east" => Some(west + span),
            "north" => Some(south + span),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(&edge(spec, v)),
            None => out.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

pub fn patterned(url: &str) -> bool {
    ["{west", "{south", "{east", "{north"].iter().any(|p| url.contains(p))
}
