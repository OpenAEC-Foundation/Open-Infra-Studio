use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Fault, Server};
use crate::sources::form::Form;

pub struct FileGrid {
    template: String,
    span: f64,
    origin: [f64; 2],
    index: Option<Index>,
}

impl FileGrid {
    pub fn of(form: &Form, is_read: fn(&str) -> bool) -> Result<FileGrid, Fault> {
        let tiles = form.tiles.clone().unwrap_or_default();
        let span = tiles.span.filter(|s| *s > 0.0).ok_or_else(|| Fault::Failed(format!("tiles.span · {}", tr("de breedte van één bestand in het stelsel van crs, bij een adres met {west}/{south}", "the width of one file in the CRS of crs, with an address holding {west}/{south}"))))?;
        if form.crs.is_none() {
            return Err(Fault::Failed(format!("crs · {}", tr("het stelsel waarin {west} en {south} staan", "the CRS {west} and {south} are given in"))));
        }
        if let Some((_, unknown)) = fill(&form.url, 0.0, 0.0, span).split_once('{') {
            return Err(Fault::Failed(format!("url · «{{{unknown}» · {}", tr("ken ik niet; geef {west}, {south}, {east} of {north}, zo nodig als {west:/1000}", "is not known; give {west}, {south}, {east} or {north}, if need be as {west:/1000}"))));
        }
        let index = tiles.index.map(|url| Index { url, names: None, is_read });
        Ok(FileGrid { template: form.url.clone(), span, origin: tiles.origin.unwrap_or_default(), index })
    }

    pub fn addresses(&mut self, server: &Server, b: [f64; 4], most: usize) -> Result<Vec<String>, Fault> {
        let (span, [x0, y0]) = (self.span, self.origin);
        let squares = |from: f64, to: f64| {
            let first = (from / span).floor() as i64;
            first..=((to / span).ceil() as i64 - 1).max(first)
        };
        let (columns, rows) = (squares(b[0] - x0, b[2] - x0), squares(b[1] - y0, b[3] - y0));
        let wanted = (columns.end() - columns.start() + 1) * (rows.end() - rows.start() + 1);
        if wanted > most as i64 {
            return Err(Fault::Failed(format!("{wanted} {}", tr("bestanden is te veel voor één keer", "files is too many at once"))));
        }
        let mut urls = Vec::new();
        for (row, column) in rows.flat_map(|row| columns.clone().map(move |column| (row, column))) {
            let url = fill(&self.template, x0 + column as f64 * span, y0 + row as f64 * span, span);
            match &mut self.index {
                Some(index) => urls.extend(index.find(server, &url)?),
                None => urls.push(url),
            }
        }
        Ok(urls)
    }
}

struct Index {
    url: String,
    names: Option<Vec<String>>,
    is_read: fn(&str) -> bool,
}

impl Index {
    fn find(&mut self, server: &Server, pattern: &str) -> Result<Vec<String>, Fault> {
        let names = match &mut self.names {
            Some(names) => names,
            unread => {
                let text = http::decode_text(server.get(&self.url)?.body);
                let mut names: Vec<String> = text.split(|c: char| c.is_whitespace() || "\"'<>/=,;".contains(c)).filter(|n| (self.is_read)(n)).map(str::to_owned).collect();
                names.sort_unstable();
                names.dedup();
                unread.insert(names)
            }
        };
        let (folder, name) = pattern.rsplit_once('/').unwrap_or(("", pattern));
        let (start, end) = name.split_once('*').unwrap_or((name, ""));
        let from = names.partition_point(|n| n.as_str() < start);
        let mut found: Vec<String> = names[from..].iter().take_while(|n| n.starts_with(start))
            .filter(|n| n.len() >= start.len() + end.len() && n.ends_with(end))
            .map(|n| format!("{folder}/{n}")).collect();
        found.reverse();
        Ok(found)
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

fn fill(template: &str, west: f64, south: f64, span: f64) -> String {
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
