use serde_json::Value as Json;

use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{kept, Area, End, Fault, Server};
use crate::sources::form::{FieldMap, Form, Layer, Sheets};
use crate::sources::meaning;
use crate::sources::techniques::file::{bounds, meets};

const MOST: usize = 400;
const ROWS: u64 = 5000;

struct Sheet {
    newest: String,
    link: Link,
}

#[derive(Clone, PartialEq)]
pub struct Link {
    pub url: String,
    pub extent: [f64; 4],
    pub crs: Option<String>,
}

pub struct Index {
    crs: String,
    looked: Vec<[f64; 4]>,
    sheets: Vec<Sheet>,
}

fn holds(outer: [f64; 4], b: [f64; 4]) -> bool {
    outer[0] <= b[0] && outer[1] <= b[1] && outer[2] >= b[2] && outer[3] >= b[3]
}

fn around(b: [f64; 4]) -> [f64; 4] {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    [b[0] - w, b[1] - h, b[2] + w, b[3] + h]
}

fn address(properties: &Json, link: &str) -> Option<String> {
    if !link.contains('{') {
        return meaning::text(&properties[link]).filter(|t| !t.trim().is_empty());
    }
    let mut pieces = link.split('{');
    let mut address = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let (field, after) = piece.split_once('}')?;
        address += &http::encode(meaning::text(&properties[field])?.trim());
        address += after;
    }
    Some(address)
}

fn extent(geometry: &Json, north_first: bool, through: &Transformer) -> Option<[f64; 4]> {
    let e = bounds(geometry)?;
    let [w, s, e, n] = if north_first { [e[1], e[0], e[3], e[2]] } else { e };
    let corners: Vec<[f64; 2]> = [[w, s], [e, s], [w, n], [e, n]].into_iter().map(|p| through.probe(p)).collect::<Result<_, _>>().ok()?;
    let side = |axis: usize| corners.iter().map(move |p| p[axis]);
    Some([side(0).fold(f64::MAX, f64::min), side(1).fold(f64::MAX, f64::min), side(0).fold(f64::MIN, f64::max), side(1).fold(f64::MIN, f64::max)])
}

fn look(server: &Server, asked: &Sheets, area: Area) -> Result<Vec<Sheet>, Fault> {
    let form = asked.index_of(server.form);
    let mut sheets = Vec::new();
    let mut fields = None;
    for layer in &form.layers {
        look_in(server, asked, &form, layer, &area, &mut sheets, &mut fields)?;
    }
    match fields {
        Some(fields) if sheets.is_empty() => Err(Fault::Failed(format!("sheets.link «{}» · {} {fields}", asked.link, tr("geen kaartblad van de index noemt zo een adres; de velden zijn", "no sheet of the index names an address that way; the fields are")))),
        _ => Ok(sheets),
    }
}

fn look_in(server: &Server, asked: &Sheets, form: &Form, layer: &Layer, area: &Area, sheets: &mut Vec<Sheet>, unlinked: &mut Option<String>) -> Result<(), Fault> {
    let index = server.beside(form, layer, area.clone());
    let mut session = index.open()?;
    let boxes = index.boxes(form.crs.as_deref().unwrap_or(session.area_crs()))?;
    for b in boxes {
        let part = session.fetch(b, ROWS);
        match part.end {
            End::All => {}
            End::Cancelled => return Err(Fault::Cancelled),
            End::Failed(fault) => return Err(fault),
            End::Capped | End::Repeated => return Err(too_many(part.features.len())),
        }
        let through = Transformer::new(form.crs.as_deref().unwrap_or(session.crs()), &area.crs)?;
        for row in part.features.iter().filter(|row| kept(form, &layer.name, row)) {
            let properties = &row["properties"];
            let Some(extent) = extent(&row["geometry"], session.north_first(), &through) else { continue };
            match address(properties, &asked.link).and_then(|link| http::joined(&form.url, link.trim())) {
                Some(url) => sheets.push(Sheet {
                    newest: asked.newest.as_ref().and_then(|field| meaning::text(&properties[field])).unwrap_or_default(),
                    link: Link { url, extent, crs: asked.sheet_crs.as_ref().map(|by| crs_named(by, properties)).transpose()? },
                }),
                None => *unlinked = properties.as_object().map(|p| p.keys().cloned().collect::<Vec<_>>().join(", ")),
            }
        }
    }
    server.heard_from(&index);
    Ok(())
}

fn crs_named(by: &FieldMap<String>, properties: &Json) -> Result<String, Fault> {
    let word = meaning::text(&properties[&by.field]).unwrap_or_default();
    meaning::listed(&by.map, &word).cloned().ok_or_else(|| Fault::Failed(format!("sheets.sheet_crs · {} «{word}» · {}", by.field, tr("staat niet in map; zet het erbij, of laat die bladen weg met sheets.filter", "is not in map; add it, or leave those sheets out with sheets.filter"))))
}

fn too_many(count: usize) -> Fault {
    Fault::Failed(format!("{count} {}", tr("bestanden is te veel voor één keer", "files is too many at once")))
}

impl Index {
    pub fn seen_in(crs: &str) -> Index {
        Index { crs: crs::normalize(crs), looked: Vec::new(), sheets: Vec::new() }
    }

    pub fn touching(&mut self, server: &Server, asked: &Sheets, b: [f64; 4]) -> Result<Vec<Link>, Fault> {
        if !self.looked.iter().any(|looked| holds(*looked, b)) {
            let wide = around(b);
            for sheet in look(server, asked, Area { crs: self.crs.clone(), bbox: wide })? {
                if !self.sheets.iter().any(|known| known.link == sheet.link) {
                    self.sheets.push(sheet);
                }
            }
            self.looked.push(wide);
        }
        let mut found: Vec<&Sheet> = self.sheets.iter().filter(|sheet| meets(Some(sheet.link.extent), b)).collect();
        let system = |sheet: &Sheet| sheet.link.crs.as_deref().map(crs::normalize).filter(|its| *its != self.crs);
        found.sort_by(|a, b| b.newest.cmp(&a.newest).then_with(|| system(a).cmp(&system(b))));
        let mut links: Vec<Link> = Vec::new();
        for sheet in found {
            if !links.iter().any(|link| link.url == sheet.link.url) {
                links.push(sheet.link.clone());
            }
        }
        if links.len() > MOST {
            return Err(too_many(links.len()));
        }
        Ok(links)
    }
}
