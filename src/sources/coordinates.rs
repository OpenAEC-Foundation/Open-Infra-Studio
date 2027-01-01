use super::{
    columns,
    fetch::{Area, Field},
};
use crate::gis::{files, vector};
use crate::lang::tr;

pub(super) struct Column {
    pub name: String,
    pub samples: Vec<Option<f64>>,
}

pub(super) struct Coordinates {
    pub columns: Vec<Column>,
    pub x: usize,
    pub y: usize,
    pub systems: Vec<String>,
    pub system: usize,
    pub other: String,
    pub recognised: bool,
}

impl Coordinates {
    pub fn read(text: &str, area: &Area) -> Option<Self> {
        let table = files::point_columns(text)?;
        let mut columns = vec![];
        let mut indices = vec![];
        for (i, name) in table.columns.iter().enumerate() {
            if name.is_empty() || columns::private(&Field { name: name.clone(), ..Default::default() }, &[]) {
                continue;
            }
            let samples: Vec<_> = table.rows.iter().map(|r| r.get(i).copied().flatten()).collect();
            if !samples.iter().any(Option::is_some) || table.columns.iter().filter(|n| n.eq_ignore_ascii_case(name)).count() != 1 {
                continue;
            }
            columns.push(Column { name: name.clone(), samples });
            indices.push(i);
        }
        let mut systems = vec!["EPSG:4326".to_owned(), area.crs.clone()];
        systems.dedup();
        let mut best = (0, 0, 0);
        let mut pick = None;
        for (system, code) in systems.iter().enumerate() {
            let Ok(bounds) = area.within(code) else { continue };
            let [w, s, e, n] = bounds;
            let nearby = [w - (e - w), s - (n - s), e + (e - w), n + (n - s)];
            for (x, a) in columns.iter().enumerate().take(128) {
                for (y, b) in columns.iter().enumerate().take(128) {
                    if x == y {
                        continue;
                    }
                    let pair = Some((indices[x], indices[y]));
                    let named = (system == 0
                        && (pair == table.geographic
                            || matches!(a.name.to_lowercase().as_str(), "laenge" | "länge") && b.name.eq_ignore_ascii_case("breite")))
                        || system == 1 && pair == table.projected;
                    let mut inside = 0;
                    let mut near = 0;
                    for (left, right) in a.samples.iter().zip(&b.samples).take(24) {
                        if let (Some(u), Some(v)) = (left, right) {
                            inside += usize::from(vector::inside([*u, *v], bounds));
                            near += usize::from(vector::inside([*u, *v], nearby));
                        }
                    }
                    let score = (inside, near, usize::from(named));
                    if score > best {
                        pick = Some((x, y, system));
                        best = score;
                    } else if score == best {
                        pick = None;
                    }
                }
            }
        }
        let (x, y, system) = pick.unwrap_or((usize::MAX, usize::MAX, 0));
        if system != 0 {
            systems.swap(0, system);
        }
        Some(Self { columns, x, y, systems, system: 0, other: String::new(), recognised: table.geographic.is_some() || table.projected.is_some() })
    }

    pub fn crs(&self) -> String {
        if let Some(code) = self.systems.get(self.system) {
            return code.clone();
        }
        let value = self.other.trim();
        if value.is_empty() {
            String::new()
        } else if value.bytes().all(|c| c.is_ascii_digit()) {
            format!("EPSG:{value}")
        } else {
            value.to_uppercase()
        }
    }

    pub fn pair(&self) -> Option<(&Column, &Column)> {
        if self.x == self.y {
            return None;
        }
        Some((self.columns.get(self.x)?, self.columns.get(self.y)?))
    }

    pub fn hint(&self) -> Option<String> {
        if self.recognised {
            return None;
        }
        let (x, y) = self.pair()?;
        Some(format!(
            "{} X={} Y={} CRS={}",
            tr("Controleer deze coördinaten voor het projectgebied:", "Check these coordinates for the project area:"),
            crate::civiel::api::quoted(&x.name),
            crate::civiel::api::quoted(&y.name),
            self.crs()
        ))
    }
}
