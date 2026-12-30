use std::collections::{BTreeMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::kinds::{Kind, Kinds, Quantity, ValueType};
use super::place::status_of;
use super::record::{Cell, Layer, Record, Target, Value};
use super::shape::Geometry;
use super::store;
use super::views::ifc as things_ifc;
use crate::identity::{self, Identities};
use crate::lang::tr;

#[derive(Clone, Debug)]
pub struct Field {
    pub key: String,
    pub title: String,
    pub unit: String,
    pub numeric: bool,
    pub value: Option<Cell>,
}

impl Field {
    fn text(key: &str, title: &str, value: Option<String>) -> Field {
        Field { key: key.into(), title: title.into(), unit: String::new(), numeric: false, value: value.filter(|v| !v.trim().is_empty()).map(Cell::Text) }
    }

    pub fn json(&self) -> Json {
        match &self.value {
            Some(Cell::Number(n)) => json!(n),
            Some(Cell::Text(t)) => json!(t),
            None => Json::Null,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Feature {
    pub kind: String,
    pub title: String,
    pub layer: String,
    pub geometry: Geometry,
    pub fields: Vec<Field>,
}

impl Feature {
    pub fn has_height(&self) -> bool {
        match &self.geometry {
            Geometry::Point(p) => p[2] != 0.0,
            Geometry::Lines(lines) => lines.iter().flatten().any(|p| p[2] != 0.0),
            Geometry::Areas(_) => false,
        }
    }

    pub fn plan(&self) -> Vec<[f64; 2]> {
        match &self.geometry {
            Geometry::Point([x, y, _]) => vec![[*x, *y]],
            Geometry::Lines(lines) => lines.iter().flatten().map(|p| [p[0], p[1]]).collect(),
            Geometry::Areas(areas) => areas.iter().flatten().flatten().copied().collect(),
        }
    }
}

#[derive(Default)]
pub struct Gathered {
    pub features: Vec<Feature>,
    pub drawn: HashSet<Handle>,
}

pub fn gather(doc: &CadDocument, chosen: &dyn Fn(&EntityType) -> bool, to_map: &dyn Fn([f64; 3]) -> [f64; 3]) -> Result<Gathered, String> {
    let ids = Identities::read(doc, identity::drawing_of(doc).unwrap_or(Uuid::nil()));
    let mut out = Gathered::default();
    let mut chosen_by_view = HashSet::new();
    let mut parts_of: BTreeMap<Uuid, Vec<_>> = BTreeMap::new();
    for e in doc.model_space_entities().filter(|e| !crate::compare::is_overlay(e)) {
        if let Some((thing, _)) = identity::view_of(e) {
            out.drawn.insert(e.common().handle);
            if chosen(e) {
                chosen_by_view.insert(thing);
            }
        } else if super::record::carried_by(e) {
            let id = ids.get(e.common().handle);
            parts_of.entry(id.object).or_default().push((id.part, identity::ring_of(e), e));
        }
    }
    if parts_of.is_empty() {
        return Ok(out);
    }
    let store = store::of(doc);
    let kinds = things_ifc::kinds_in(store)?;
    let deliveries = things_ifc::deliveries_in(store, &kinds)?;
    for (id, mut parts) in parts_of {
        let Some(shown) = super::views::shown(id, &mut parts) else { continue };
        out.drawn.extend(parts.iter().map(|(_, _, e)| e.common().handle));
        let by_view = chosen_by_view.contains(&id) || identity::stored_id(parts[0].2).is_some_and(|stored| chosen_by_view.contains(&stored));
        if !by_view && !parts.iter().any(|(_, _, e)| chosen(e)) {
            continue;
        }
        let layer = parts[0].2.common().layer.clone();
        let record = &shown.record;
        let kind = kinds.get(&record.kind);
        let delivery = record.origin.as_ref().and_then(|o| deliveries.get(&o.delivery));
        out.features.push(Feature {
            kind: record.kind.split('@').next().unwrap_or(&record.kind).to_owned(),
            title: kind.map_or_else(|| record.kind.clone(), |k| k.name.get(language()).or_else(|| k.name.get("en")).unwrap_or(&k.kind).clone()),
            geometry: on_the_map(&shown.geometry, to_map),
            fields: fields(id, record, &kinds, delivery, &layer),
            layer,
        });
    }
    Ok(out)
}

fn language() -> &'static str {
    crate::sources::draft::language()
}

fn on_the_map(geometry: &Geometry, to_map: &dyn Fn([f64; 3]) -> [f64; 3]) -> Geometry {
    let closed = |ring: &Vec<[f64; 2]>| {
        let mut ring: Vec<[f64; 2]> = ring.iter().map(|p| to_map([p[0], p[1], 0.0])).map(|p| [p[0], p[1]]).collect();
        if ring.first() != ring.last() {
            ring.push(ring[0]);
        }
        ring
    };
    match geometry {
        Geometry::Point(p) => Geometry::Point(to_map(*p)),
        Geometry::Lines(lines) => Geometry::Lines(lines.iter().map(|line| line.iter().map(|p| to_map(*p)).collect()).collect()),
        Geometry::Areas(areas) => Geometry::Areas(areas.iter().map(|rings| rings.iter().map(closed).collect()).collect()),
    }
}

fn fields(id: Uuid, record: &Record, kinds: &Kinds, delivery: Option<&things_ifc::Delivery>, layer: &str) -> Vec<Field> {
    let kind = kinds.get(&record.kind);
    let origin = record.origin.as_ref();
    let mut out = vec![
        Field::text("thing_id", tr("Id van het object", "Object id"), Some(id.to_string())),
        Field::text("kind", tr("Soort", "Kind"), Some(record.kind.clone())),
        Field::text("laag", tr("Laag", "Layer"), Some(layer.to_owned())),
        Field::text("status", "Status", Some(things_ifc::status_word(status_of(record)))),
        Field::text("source_id", tr("Id bij de bron", "Id at the source"), origin.and_then(|o| o.source.clone())),
        Field::text("source", tr("Bron", "Source"), origin.map(|o| o.form.clone())),
        Field::text("attribution", tr("Bronvermelding", "Attribution"), delivery.map(|d| d.attribution.clone())),
        Field::text("licence", tr("Licentie", "Licence"), delivery.map(|d| d.licence.clone())),
    ];
    let mut said = Vec::new();
    let known = kind.into_iter().flat_map(|k| k.properties.keys());
    let unlisted = record.properties.keys().filter(|name| kind.is_none_or(|k| k.property(name).is_none()));
    for name in known.chain(unlisted) {
        let field = property(record, kind, kind.map(|own| kinds.newest_telling(own, name)), name);
        if field.value.is_some() {
            said.push(format!("{name}={}", said_by(record, kind, name)));
        }
        add(&mut out, field);
    }
    for (role, target) in &record.relations {
        let to = match target {
            Target::Thing(id) => id.to_string(),
            Target::Source(id) => id.clone(),
        };
        let title = kind.and_then(|k| k.roles.get(role)).map_or_else(|| role.clone(), |r| r.called(role, language()));
        add(&mut out, Field::text(role, &title, Some(to)));
    }
    add(&mut out, Field::text("values_from", tr("Herkomst van de waarden", "Where the values come from"), Some(said.join("; "))));
    for (name, value) in record.source_columns() {
        let cell = Cell::from_source(value);
        add(&mut out, Field { key: name.clone(), title: name.clone(), unit: String::new(), numeric: matches!(cell, Some(Cell::Number(_))), value: cell });
    }
    out
}

fn add(fields: &mut Vec<Field>, mut field: Field) {
    let taken = |key: &str| ["fid", "geom"].iter().copied().chain(fields.iter().map(|f| f.key.as_str())).any(|k| k.eq_ignore_ascii_case(key));
    if taken(&field.key) {
        field.key = (2..).map(|n| format!("{}_{n}", field.key)).find(|key| !taken(key)).expect("a free name");
    }
    fields.push(field);
}

fn property(record: &Record, own: Option<&Kind>, newest: Option<&Kind>, name: &str) -> Field {
    let in_one_column = own.zip(newest).is_none_or(|(own, newest)| newest.counts_like(own, name));
    let kind = if in_one_column { newest } else { own };
    let told = kind.and_then(|k| k.property(name));
    let read = value_of(record, own, name);
    let value = match kind.map_or(read.clone(), |kind| kind.told_from(own, name, &read)) {
        Value::Number(n) => Some(Cell::Number(told.map_or(n, |p| p.for_people(n)))),
        Value::Elevation(e) => Some(Cell::Number(e.metres())),
        Value::Text(t) => Some(Cell::Text(t)),
        Value::Table(rows) => Some(Cell::Text(things_ifc::table_text(&rows))),
        Value::Unknown(_) => None,
    };
    Field {
        key: kind.filter(|_| !in_one_column).map_or_else(|| name.to_owned(), |own| format!("{name}_{}", own.revision)),
        title: kind.map_or_else(|| name.to_owned(), |k| k.property_name(name, language())),
        unit: match told {
            Some(p) if p.quantity == Some(Quantity::Elevation) => tr("m, hoogte ten opzichte van het peil", "m, height above the datum").to_owned(),
            Some(p) => p.unit_for_people().to_owned(),
            None => String::new(),
        },
        numeric: told.is_some_and(|p| p.value_type() == ValueType::Number),
        value,
    }
}

fn value_of(record: &Record, kind: Option<&Kind>, name: &str) -> Value {
    kind.map(|k| record.value(k, name)).or_else(|| record.effective(name).cloned()).unwrap_or(Value::Unknown(super::record::Reason::Absent))
}

fn said_by(record: &Record, kind: Option<&Kind>, name: &str) -> String {
    let own = record.effective(name).is_some_and(|v| !matches!(v, Value::Unknown(_)));
    let by = match kind.and_then(|k| record.number_replaced_in(k, name)).or_else(|| record.layer_of(name).filter(|_| own)) {
        Some(Layer::Supplied) if record.measured(name).is_some() => "supplied, meaning measured",
        Some(layer) => layer.word(),
        None => "computed",
    };
    match value_of(record, kind, name) {
        Value::Elevation(e) => match e.datum() {
            Some(datum) => format!("{by}, {datum}"),
            None => format!("{by}, datum unknown"),
        },
        _ => by.to_owned(),
    }
}

pub fn geojson(feature: &Feature, lon_lat: &dyn Fn([f64; 2]) -> Result<Json, String>, height_property: &str) -> Result<Json, String> {
    let flat = |p: &[f64; 3]| lon_lat([p[0], p[1]]);
    let geometry = match &feature.geometry {
        Geometry::Point(p) => json!({"type": "Point", "coordinates": flat(p)?}),
        Geometry::Lines(lines) => json!({"type": "MultiLineString", "coordinates": lines.iter().map(|line| line.iter().map(flat).collect::<Result<Vec<_>, _>>()).collect::<Result<Vec<_>, _>>()?}),
        Geometry::Areas(areas) => {
            let ring = |ring: &Vec<[f64; 2]>| ring.iter().map(|p| lon_lat(*p)).collect::<Result<Vec<_>, _>>();
            json!({"type": "MultiPolygon", "coordinates": areas.iter().map(|rings| rings.iter().map(ring).collect::<Result<Vec<_>, _>>()).collect::<Result<Vec<_>, _>>()?})
        }
    };
    let mut properties: serde_json::Map<String, Json> = feature.fields.iter().map(|f| (f.key.clone(), f.json())).collect();
    let heights = match &feature.geometry {
        Geometry::Point(p) if feature.has_height() => json!(p[2]),
        Geometry::Lines(lines) if feature.has_height() => json!(lines.iter().map(|line| line.iter().map(|p| p[2]).collect::<Vec<_>>()).collect::<Vec<_>>()),
        _ => Json::Null,
    };
    properties.insert(height_property.to_owned(), heights);
    Ok(json!({"type": "Feature", "geometry": geometry, "properties": properties}))
}

const POINT: u32 = 1;
const LINE: u32 = 2;
const POLYGON: u32 = 3;
const LINES: u32 = 5;
const POLYGONS: u32 = 6;
const WITH_HEIGHT: u32 = 1000;

fn wkb(feature: &Feature) -> Vec<u8> {
    fn number(out: &mut Vec<u8>, n: usize) {
        out.extend_from_slice(&(n as u32).to_le_bytes());
    }
    fn head(out: &mut Vec<u8>, code: u32) {
        out.push(1);
        out.extend_from_slice(&code.to_le_bytes());
    }
    let height = feature.has_height();
    let shape = |code: u32| if height { code + WITH_HEIGHT } else { code };
    let point = |out: &mut Vec<u8>, p: &[f64; 3]| p.iter().take(if height { 3 } else { 2 }).for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    let mut out = Vec::new();
    match &feature.geometry {
        Geometry::Point(p) => {
            head(&mut out, shape(POINT));
            point(&mut out, p);
        }
        Geometry::Lines(lines) => {
            head(&mut out, shape(LINES));
            number(&mut out, lines.len());
            for line in lines {
                head(&mut out, shape(LINE));
                number(&mut out, line.len());
                line.iter().for_each(|p| point(&mut out, p));
            }
        }
        Geometry::Areas(areas) => {
            head(&mut out, POLYGONS);
            number(&mut out, areas.len());
            for rings in areas {
                head(&mut out, POLYGON);
                number(&mut out, rings.len());
                for ring in rings {
                    number(&mut out, ring.len());
                    ring.iter().flatten().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
                }
            }
        }
    }
    out
}

fn shape_of(geometry: &Geometry) -> (&'static str, &'static str) {
    match geometry {
        Geometry::Point(_) => ("point", "POINT"),
        Geometry::Lines(_) => ("line", "MULTILINESTRING"),
        Geometry::Areas(_) => ("area", "MULTIPOLYGON"),
    }
}

pub fn write_tables(db: &rusqlite::Connection, features: &[Feature], srs: i32) -> rusqlite::Result<()> {
    let mut tables: BTreeMap<(&str, &str), Vec<&Feature>> = BTreeMap::new();
    for feature in features {
        tables.entry((&feature.kind, shape_of(&feature.geometry).0)).or_default().push(feature);
    }
    if tables.is_empty() {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE gpkg_data_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, name TEXT, title TEXT, description TEXT, mime_type TEXT, constraint_name TEXT, CONSTRAINT pk_gdc PRIMARY KEY (table_name, column_name), CONSTRAINT gdc_tn UNIQUE (table_name, name));
         CREATE TABLE gpkg_data_column_constraints (constraint_name TEXT NOT NULL, constraint_type TEXT NOT NULL, value TEXT, min NUMERIC, min_is_inclusive BOOLEAN, max NUMERIC, max_is_inclusive BOOLEAN, description TEXT, CONSTRAINT gdcc_ntv UNIQUE (constraint_name, constraint_type, value));
         INSERT INTO gpkg_extensions VALUES ('gpkg_data_columns', NULL, 'gpkg_schema', 'http://www.geopackage.org/spec/#extension_schema', 'read-write');
         INSERT INTO gpkg_extensions VALUES ('gpkg_data_column_constraints', NULL, 'gpkg_schema', 'http://www.geopackage.org/spec/#extension_schema', 'read-write');",
    )?;
    for ((kind, shape), rows) in &tables {
        let alone = tables.keys().filter(|(other, _)| other == kind).count() == 1;
        let table = if alone { kind.to_string() } else { format!("{kind}_{shape}") };
        write_table(db, &table, rows, srs)?;
    }
    Ok(())
}

fn write_table(db: &rusqlite::Connection, table: &str, rows: &[&Feature], srs: i32) -> rusqlite::Result<()> {
    use rusqlite::{params, types::Value as Sql};
    let quoted = crate::gis::files::sql_name;
    let mut columns: Vec<&Field> = Vec::new();
    for field in rows.iter().flat_map(|row| &row.fields) {
        if let Some(column) = columns.iter_mut().find(|c| c.key.eq_ignore_ascii_case(&field.key)) {
            if column.value.is_none() || matches!(field.value, Some(Cell::Text(_))) {
                *column = field;
            }
        } else {
            columns.push(field);
        }
    }
    let geometry = shape_of(&rows[0].geometry).1;
    let definitions: String = columns.iter().map(|c| format!(", {} {}", quoted(&c.key), if c.numeric { "REAL" } else { "TEXT" })).collect();
    db.execute_batch(&format!("CREATE TABLE {} (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom {geometry}{definitions});", quoted(table)))?;
    let names: String = columns.iter().map(|c| format!(", {}", quoted(&c.key))).collect();
    let marks = ", ?".repeat(columns.len());
    let mut insert = db.prepare(&format!("INSERT INTO {} (geom{names}) VALUES (?{marks})", quoted(table)))?;
    let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for row in rows {
        for [x, y] in row.plan() {
            bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
        }
        let mut blob = vec![b'G', b'P', 0, 1];
        blob.extend_from_slice(&srs.to_le_bytes());
        blob.extend(wkb(row));
        let values = columns.iter().map(|c| match row.fields.iter().find(|f| f.key.eq_ignore_ascii_case(&c.key)).and_then(|f| f.value.clone()) {
            Some(Cell::Number(n)) if c.numeric => Sql::Real(n),
            Some(Cell::Number(n)) => Sql::Text(n.to_string()),
            Some(Cell::Text(t)) => Sql::Text(t),
            None => Sql::Null,
        });
        insert.execute(rusqlite::params_from_iter(std::iter::once(Sql::Blob(blob)).chain(values)))?;
    }
    db.execute(
        "INSERT INTO gpkg_contents (table_name, data_type, identifier, description, min_x, min_y, max_x, max_y, srs_id) VALUES (?1, 'features', ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![table, rows[0].title, bounds[0], bounds[1], bounds[2], bounds[3], srs],
    )?;
    let with_height = rows.iter().filter(|row| row.has_height()).count();
    let z = if with_height == 0 { 0 } else if with_height == rows.len() { 1 } else { 2 };
    db.execute("INSERT INTO gpkg_geometry_columns VALUES (?1, 'geom', ?2, ?3, ?4, 0)", params![table, geometry, srs, z])?;
    let mut titles = HashSet::new();
    for column in columns {
        let title = std::iter::once(column.title.clone()).chain((2..).map(|n| format!("{}_{n}", column.title)))
            .find(|name| titles.insert(name.to_lowercase())).expect("a free title");
        db.execute("INSERT INTO gpkg_data_columns (table_name, column_name, name, title, description) VALUES (?1, ?2, ?3, ?3, ?4)", params![table, column.key, title, column.unit])?;
    }
    Ok(())
}
