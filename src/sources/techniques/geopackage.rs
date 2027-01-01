use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value as Json;

use super::file::{self, bounds, meets, Nowhere};
use super::pages::Pages;
use super::zipped;
use super::ranges::{joined_up, only_whole, total, Remote, Span};
use crate::gis::files;
use crate::gis::http::Standing;
use crate::lang::tr;
use crate::sources::fetch::{date, megabytes, Counted, End, Fault, Field, Note, Part, Server, Session};

const START: u64 = 64 * 1024;
const LIST_OF_TABLES: u64 = 1;
const LONGEST_READ_AHEAD: u64 = 1024 * 1024;
const ROWS_AT_ONCE: usize = 5000;
const DEEPEST_INDEX: usize = 40;
const ROOT: i64 = 1;
const CELL: usize = 24;

pub enum Stop {
    Unfit(String),
    Fault(Fault),
}

impl From<Fault> for Stop {
    fn from(fault: Fault) -> Stop {
        match fault {
            Fault::OnlyWhole(says) => Stop::Unfit(says),
            fault => Stop::Fault(fault),
        }
    }
}

#[derive(Clone)]
pub struct Table {
    pub name: String,
    pub crs: Option<String>,
    unread: Option<files::Unresolved>,
    geometry: String,
    updated: Option<String>,
    pub extent: Option<[f64; 4]>,
    pub said: String,
}

struct Indexed {
    none: bool,
    missing: u64,
}

struct Book<'a> {
    remote: Remote<'a>,
    db: Connection,
    pages: Arc<Pages>,
    page: u64,
    delivered: Cell<bool>,
}

fn number(bytes: &[u8], at: usize) -> u64 {
    u64::from(u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]))
}

fn short_number(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

fn below(page: &[u8], head: usize) -> Vec<u64> {
    const BRANCHES_OF_A_TABLE: u8 = 0x05;
    const HEAD_OF_A_BRANCH: usize = 12;
    if page.get(head) != Some(&BRANCHES_OF_A_TABLE) {
        return Vec::new();
    }
    let cells = (0..short_number(page, head + 3)).map(|i| head + HEAD_OF_A_BRANCH + 2 * i).take_while(|at| at + 2 <= page.len()).map(|at| short_number(page, at));
    cells.filter(|at| at + 4 <= page.len()).chain([head + 8]).map(|at| number(page, at)).collect()
}

fn page_size(name: &str, start: &[u8], size: u64) -> Result<u64, Stop> {
    let damaged = |why: &str| Stop::Fault(Fault::Failed(format!("{name} · {why}")));
    if start.len() < 100 || !start.starts_with(b"SQLite format 3\0") {
        return Err(damaged(tr("geen GeoPackage", "not a GeoPackage")));
    }
    if start[18] == 2 || start[19] == 2 {
        return Err(Stop::Unfit(format!("{name} · {}", tr("dit GeoPackage staat in de schrijfstand (WAL): wat er het laatst in kwam, kan in een ander bestand staan", "this GeoPackage is in write mode (WAL): what was added last may stand in another file"))));
    }
    let page = match short_number(start, 16) {
        1 => 65_536,
        page if page >= 512 && page.is_power_of_two() => page as u64,
        _ => return Err(damaged(tr("dit GeoPackage is beschadigd", "this GeoPackage is damaged"))),
    };
    let said = number(start, 28) * page;
    if number(start, 24) == number(start, 92) && said > size {
        return Err(damaged(&format!("{} {} / {}", tr("dit GeoPackage is niet compleet:", "this GeoPackage is not complete:"), megabytes(size), megabytes(said))));
    }
    Ok(page)
}

impl<'a> Book<'a> {
    fn open(server: &'a Server<'a>, url: &str, standing: Standing) -> Result<Book<'a>, Stop> {
        let kept = file::folder_of(server, url).join("parts");
        let remote = Remote::open_as(server, url, &kept, standing)?;
        let start = 0..START.min(remote.pieces.size);
        remote.get(std::slice::from_ref(&start))?;
        let page = page_size(&file::file_name(url), &remote.pieces.cut(start).unwrap_or_default(), remote.pieces.size)?;
        let (db, pages) = Pages::connect(&remote.pieces).map_err(|e| Fault::Failed(format!("GeoPackage: {e}")))?;
        let book = Book { remote, db, pages, page, delivered: Cell::new(false) };
        book.fetch_tree(LIST_OF_TABLES)?;
        Ok(book)
    }

    fn fetch_tree(&self, root: u64) -> Result<(), Fault> {
        let mut level = vec![root];
        for _ in 0..DEEPEST_INDEX {
            let spans: Vec<Span> = level.iter().map(|page| self.span(*page)).filter(|span| span.end <= self.remote.pieces.size).collect();
            self.remote.get(&spans)?;
            level = spans.into_iter().flat_map(|span| {
                let head = if span.start == 0 { 100 } else { 0 };
                self.remote.pieces.cut(span).map(|page| below(&page, head)).unwrap_or_default()
            }).collect();
            if level.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn span(&self, page: u64) -> Span {
        let start = page.saturating_sub(1) * self.page;
        start..start + self.page
    }

    fn fault(&self, error: rusqlite::Error) -> Fault {
        let damaged = matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase));
        let why = if damaged { tr("dit GeoPackage is beschadigd", "this GeoPackage is damaged") } else { "GeoPackage" };
        Fault::Failed(format!("{} · {why}: {error}", file::file_name(&self.remote.file.url)))
    }

    fn ask<J, T>(&self, jobs: &[J], work: impl Fn(&Connection, &J) -> rusqlite::Result<T>) -> Result<Vec<T>, Fault> {
        let mut answers: Vec<Option<T>> = jobs.iter().map(|_| None).collect();
        let mut ahead: Vec<Span> = vec![0..0; jobs.len()];
        let mut open: Vec<usize> = (0..jobs.len()).collect();
        while !open.is_empty() {
            let mut asked = Vec::new();
            let mut left = Vec::new();
            for i in open {
                if self.remote.file.server.cancelled() {
                    return Err(Fault::Cancelled);
                }
                let answer = work(&self.db, &jobs[i]);
                let wanted = self.pages.wanted();
                let Some(next) = wanted.first() else {
                    answers[i] = Some(answer.map_err(|e| self.fault(e))?);
                    continue;
                };
                let goes_on = !ahead[i].is_empty() && next.start == ahead[i].end;
                let length = if goes_on { (2 * (ahead[i].end - ahead[i].start)).min(LONGEST_READ_AHEAD) } else { next.end - next.start };
                ahead[i] = next.start..(next.start + length.max(next.end - next.start)).min(self.remote.pieces.size);
                asked.push(ahead[i].clone());
                asked.extend(wanted.into_iter().skip(1));
                left.push(i);
            }
            self.remote.get(&asked)?;
            open = left;
        }
        Ok(answers.into_iter().flatten().collect())
    }

    fn once<T>(&self, work: impl Fn(&Connection) -> rusqlite::Result<T>) -> Result<T, Fault> {
        let mut answers = self.ask(&[()], |db, ()| work(db))?;
        answers.pop().ok_or(Fault::Cancelled)
    }

    fn tables(&self) -> Result<Vec<Table>, Fault> {
        let listed = self.once(|db| Ok(files::gpkg_tables(db)))??;
        self.ask(&listed, |db, (name, geometry, srs)| {
            let system = files::gpkg_crs(db, *srs);
            db.query_row("SELECT * FROM gpkg_contents WHERE table_name = ?1", [name], |row| {
                let text = |column: &str| row.get::<_, Option<String>>(column).ok().flatten().filter(|t| !t.trim().is_empty());
                let side = |column: &str| row.get::<_, Option<f64>>(column).ok().flatten();
                let sides: Option<Vec<f64>> = ["min_x", "min_y", "max_x", "max_y"].into_iter().map(side).collect();
                Ok(Table {
                    name: name.clone(),
                    geometry: geometry.clone(),
                    crs: system.as_ref().ok().cloned().flatten(),
                    unread: system.err(),
                    updated: text("last_change").and_then(|t| date(&Json::String(t))),
                    extent: sides.and_then(|s| s.try_into().ok()),
                    said: ["identifier", "description"].into_iter().filter_map(text).filter(|t| t != name).collect::<Vec<_>>().join("\n"),
                })
            })
        })
    }

    fn count(&self, table: &str) -> Option<u64> {
        self.once(|db| db.query_row("SELECT feature_count FROM gpkg_ogr_contents WHERE table_name = ?1", [table], |r| r.get::<_, Option<i64>>(0)).optional()).ok()??.and_then(|n| n.try_into().ok())
    }

    fn fields(&self, table: &Table) -> Result<Vec<Field>, Fault> {
        const NUMBERS: [&str; 6] = ["INT", "REAL", "DOUBLE", "FLOAT", "NUMERIC", "DECIMAL"];
        let mut fields = self.once(|db| {
            let mut statement = db.prepare_cached("SELECT name, type FROM pragma_table_info(?1)")?;
            let rows = statement.query_map([&table.name], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        fields.retain(|(name, kind)| !name.eq_ignore_ascii_case(&table.geometry) && !kind.eq_ignore_ascii_case("BLOB"));
        let described = self.once(|db| {
            let mut statement = db.prepare_cached("SELECT column_name, title, description FROM gpkg_data_columns WHERE table_name = ?1")?;
            let rows = statement.query_map([&table.name], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        }).unwrap_or_default();
        Ok(fields.into_iter().map(|(name, kind)| {
            let words = described.iter().find(|(column, ..)| *column == name);
            Field {
                number: NUMBERS.iter().any(|n| kind.to_ascii_uppercase().contains(n)),
                alias: words.and_then(|(_, title, _)| title.clone()),
                description: words.and_then(|(.., description)| description.clone()),
                name,
                ..Field::default()
            }
        }).collect())
    }

    fn has_index(&self, table: &Table) -> Result<bool, Fault> {
        Ok(self.once(|db| file::index_of(db, &table.name, &table.geometry))?.is_some())
    }

    fn near(&self, table: &Table, area: [f64; 4]) -> Result<Vec<i64>, Fault> {
        let damaged = || Fault::Failed(format!("{} · {}: {}", file::file_name(&self.remote.file.url), table.name, tr("de ruimtelijke index is beschadigd", "the spatial index is damaged")));
        let sql = format!("SELECT data FROM {} WHERE nodeno = ?1", files::sql_name(&format!("rtree_{}_{}_node", table.name, table.geometry)));
        let mut nodes = vec![ROOT];
        let mut levels_below = None;
        for _ in 0..DEEPEST_INDEX {
            let read = self.ask(&nodes, |db, node| db.prepare_cached(&sql)?.query_row([node], |r| r.get::<_, Vec<u8>>(0)).optional())?;
            let mut inside = Vec::new();
            for node in read {
                let node = node.filter(|n| n.len() >= 4 && n.len() >= 4 + CELL * short_number(n, 2)).ok_or_else(damaged)?;
                levels_below.get_or_insert(short_number(&node, 0));
                for cell in node[4..].chunks_exact(CELL).take(short_number(&node, 2)) {
                    let side = |i: usize| f64::from(f32::from_bits(number(cell, 8 + 4 * i) as u32));
                    if meets(Some([side(0), side(2), side(1), side(3)]), area) {
                        inside.push(((number(cell, 0) << 32) | number(cell, 4)) as i64);
                    }
                }
            }
            match levels_below {
                Some(0) | None => {
                    inside.sort_unstable();
                    return Ok(inside);
                }
                Some(levels) => levels_below = Some(levels - 1),
            }
            nodes = inside;
        }
        Err(damaged())
    }

    fn rows(&self, table: &Table, ids: &[i64]) -> Result<Vec<Json>, Fault> {
        let sql = format!("SELECT * FROM {} WHERE rowid = ?1", files::sql_name(&table.name));
        let read = self.ask(ids, |db, id| {
            let mut statement = db.prepare_cached(&sql)?;
            let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
            statement.query_row([id], |row| file::package_feature(&names, &table.geometry, row)).optional()
        })?;
        self.remote.pieces.make_room();
        read.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| Fault::Failed(format!("{} · {}: {}", file::file_name(&self.remote.file.url), table.name,
            tr("de ruimtelijke index noemt objecten die niet in de tabel staan; het bestand is beschadigd", "the spatial index names objects that are not in the table; the file is damaged"))))
    }

    fn count_of_the_index(&self, table: &Table) -> Result<u64, Fault> {
        let listed = format!("rtree_{}_{}_rowid", table.name, table.geometry);
        let root = self.once(|db| db.query_row("SELECT rootpage FROM sqlite_master WHERE name = ?1", [&listed], |r| r.get::<_, i64>(0)).optional())?;
        let Some(root) = root.and_then(|page| u64::try_from(page).ok()) else { return Ok(0) };
        self.fetch_tree(root)?;
        let rows = self.once(|db| db.query_row(&format!("SELECT count(*) FROM {}", files::sql_name(&listed)), [], |r| r.get::<_, i64>(0)))?;
        Ok(u64::try_from(rows).unwrap_or(0))
    }

    fn indexed_rows(&self, table: &Table) -> Result<Indexed, Fault> {
        let node = files::sql_name(&format!("rtree_{}_{}_node", table.name, table.geometry));
        let number = |questions: &[String]| self.ask(questions, |db, sql| Ok(db.query_row(sql, [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().and_then(|n| u64::try_from(n).ok())));
        let told = number(&[
            format!("SELECT (length(data) - 4) / {CELL} * (substr(data, 3, 2) <> x'0000') FROM {node} WHERE nodeno = {ROOT}"),
            format!("SELECT max(nodeno) FROM {node}"),
            format!("SELECT feature_count FROM gpkg_ogr_contents WHERE table_name = '{}'", table.name.replace('\'', "''")),
        ])?;
        let at_most = if self.remote.pieces.size <= file::FETCHED_UNASKED {
            self.count_of_the_index(table)?
        } else {
            told[0].zip(told[1]).map_or(u64::MAX, |(cells, nodes)| cells.saturating_mul(nodes))
        };
        let rows = match told[2] {
            None if at_most == 0 => number(&[format!("SELECT EXISTS (SELECT 1 FROM {})", files::sql_name(&table.name))])?[0],
            counted => counted,
        };
        Ok(Indexed { none: at_most == 0, missing: rows.unwrap_or(0).saturating_sub(at_most) })
    }
}

pub struct Package<'a> {
    server: &'a Server<'a>,
    url: String,
    may_come_whole: bool,
    book: Rc<Book<'a>>,
}

impl<'a> Package<'a> {
    pub fn read<T>(server: &'a Server<'a>, url: &str, standing: Standing, may_come_whole: bool, read: impl Fn(Package<'a>) -> Result<T, Stop>) -> Result<T, Stop> {
        match Package::open(server, url, standing.clone(), may_come_whole).and_then(&read) {
            Err(Stop::Fault(Fault::Renewed(_))) => match server.standing(url)? {
                now if now.is_proven_same_as(&standing) => Err(only_whole(url).into()),
                now => Package::open(server, url, now, may_come_whole).and_then(read),
            },
            read => read,
        }
    }

    fn open(server: &'a Server<'a>, url: &str, standing: Standing, may_come_whole: bool) -> Result<Package<'a>, Stop> {
        if !standing.names_a_version() {
            return Err(Stop::Unfit(format!("{} · {}", file::file_name(url), tr("deze server zegt niet welke versie van het bestand hij geeft; in delen gelezen kunnen twee versies door elkaar raken", "this server does not say which version of the file it gives; read in parts, two versions could be mixed"))));
        }
        Ok(Package { server, url: url.to_owned(), may_come_whole, book: Rc::new(Book::open(server, url, standing)?) })
    }

    pub fn size(&self) -> u64 {
        self.book.remote.pieces.size
    }

    pub fn tables(&self) -> Result<Vec<Table>, Fault> {
        self.book.tables()
    }

    pub fn layers(&self, name: &str) -> Result<Vec<RemoteLayer<'a>>, Stop> {
        let tables = self.tables()?;
        let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
        if names.is_empty() {
            return Err(Stop::Fault(Fault::Failed(format!("{} · {}", file::file_name(&self.url), tr("dit GeoPackage bevat geen laag met objecten op de kaart", "this GeoPackage holds no layer with objects on the map")))));
        }
        let chosen = match (name, names.len()) {
            ("", 1) => vec![0],
            _ => zipped::choose(name, &names).map_err(Fault::Failed)?,
        };
        chosen.into_iter().map(|i| self.layer(tables[i].clone())).collect()
    }

    fn layer(&self, table: Table) -> Result<RemoteLayer<'a>, Stop> {
        let unfit = |why: &str| Err(Stop::Unfit(format!("{} · {} · {why}", file::file_name(&self.url), table.name)));
        if !self.book.has_index(&table)? {
            return unfit(tr("deze laag heeft geen ruimtelijke index; zonder index moet het hele bestand gelezen worden", "this layer has no spatial index; without one the whole file has to be read"));
        }
        let indexed = self.book.indexed_rows(&table)?;
        if indexed.missing > 0 && (indexed.none || self.may_come_whole) {
            return unfit(tr("de ruimtelijke index noemt niet alle objecten van deze laag; daarom moet het hele bestand gelezen worden", "the spatial index does not name all objects of this layer; so the whole file has to be read"));
        }
        if let (None, Some(said)) = (&self.server.form.crs, &table.unread) {
            return Err(Fault::Failed(files::unread_warning(&table.name, said)).into());
        }
        let crs = self.server.form.crs.clone().or_else(|| table.crs.clone()).ok_or_else(|| Fault::NoSystem { says: file::names_no_crs(&table.name, self.server), places: Vec::new() })?;
        crate::gis::crs::ensure(&crs).map_err(Fault::Failed)?;
        Ok(RemoteLayer { server: self.server, url: self.url.clone(), book: self.book.clone(), table, crs, not_indexed: indexed.missing, nowhere: Nowhere::default() })
    }
}

pub struct RemoteLayer<'a> {
    server: &'a Server<'a>,
    pub url: String,
    book: Rc<Book<'a>>,
    pub table: Table,
    crs: String,
    not_indexed: u64,
    nowhere: Nowhere,
}

impl RemoteLayer<'_> {
    pub fn fields(&self) -> Result<Vec<Field>, Fault> {
        self.book.fields(&self.table)
    }

    pub fn count(&self) -> Option<u64> {
        self.book.count(&self.table.name)
    }

    fn turned(&self, area: [f64; 4]) -> [f64; 4] {
        if self.north_first() { [area[1], area[0], area[3], area[2]] } else { area }
    }

    fn read_bytes(&self) -> u64 {
        total(&joined_up(self.book.remote.pieces.used(), 0))
    }

    pub fn counted(&self, area: [f64; 4]) -> Result<Counted, Fault> {
        let objects = self.book.near(&self.table, self.turned(area))?.len() as u64;
        let coming = objects * self.book.page;
        Ok(Counted { objects: Some(objects), before_filter: !self.server.filters().is_empty(), bytes: Some(self.read_bytes() + coming), coming: Some(coming) })
    }

    fn features(&mut self, area: [f64; 4], room: u64) -> Result<Part, Fault> {
        let area = self.turned(area);
        let ids = self.book.near(&self.table, area)?;
        let room = usize::try_from(room).unwrap_or(usize::MAX);
        let mut features = Vec::new();
        let mut nowhere = Nowhere::default();
        let mut read = 0;
        while read < ids.len() && features.len() < room {
            let next = &ids[read..ids.len().min(read + ROWS_AT_ONCE.min(room - features.len()))];
            self.server.tell(format!("{read} / {} {}; {}", ids.len(), tr("objecten", "objects"), megabytes(self.read_bytes())));
            for feature in self.book.rows(&self.table, next)? {
                let around = bounds(&feature["geometry"]);
                if around.is_none() {
                    nowhere.see(self.server, &feature, None);
                }
                if meets(around, area) {
                    features.push(feature);
                }
            }
            read += next.len();
        }
        nowhere.unread(self.not_indexed);
        self.nowhere = nowhere;
        let all = read == ids.len();
        Ok(Part { matched: Some(if all { features.len() } else { ids.len() } as u64), end: if all { End::All } else { End::Capped }, features })
    }
}

impl Session for RemoteLayer<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn north_first(&self) -> bool {
        self.server.north_first(false)
    }

    fn divisible(&self) -> bool {
        false
    }

    fn fetch(&mut self, area: [f64; 4], room: u64) -> Part {
        let mut got = self.features(area, room);
        if matches!(got, Err(Fault::Renewed(_))) && !self.book.delivered.get() {
            let again = self.server.standing(&self.url).map_err(Stop::Fault).and_then(|standing| Package::read(self.server, &self.url, standing, false, |package| package.layers(&self.table.name)));
            got = match again.map(|mut layers| layers.swap_remove(0)) {
                Ok(layer) if layer.crs == self.crs => {
                    *self = layer;
                    self.features(area, room)
                }
                Ok(layer) => Err(layer.book.remote.file.renewed()),
                Err(Stop::Unfit(says)) => Err(Fault::Failed(says)),
                Err(Stop::Fault(fault)) => Err(fault),
            };
        }
        if got.is_ok() {
            self.book.delivered.set(true);
        }
        got.unwrap_or_else(|fault| Part { end: fault.into(), ..Part::default() })
    }

    fn notes(&self) -> Vec<Note> {
        [Note::ReadParts { release: Some(file::file_name(&self.url)), bytes: self.read_bytes() }].into_iter().chain(self.nowhere.note()).collect()
    }

    fn updated(&self) -> Option<String> {
        self.table.updated.clone()
    }
}
