use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::{Buf, Bytes};
use ::parquet::basic::{ConvertedType, LogicalType, Repetition, TimeUnit, Type as Physical};
use ::parquet::column::page::PageReader;
use ::parquet::column::reader::{get_column_reader, ColumnReader};
use ::parquet::errors::{ParquetError, Result as Read};
use ::parquet::file::metadata::{ParquetMetaData, ParquetMetaDataReader};
use ::parquet::file::reader::{ChunkReader, Length};
use ::parquet::file::serialized_reader::SerializedPageReader;
use ::parquet::file::statistics::Statistics;
use ::parquet::schema::types::{ColumnDescriptor, Type};
use serde_json::{json, Map, Value as Json};

use super::file;
use crate::gis::crs;
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{date, passes, Answer, Area, Counted, End, Fault, Field, Note, Offered, Part, Server, Session, Technique};
use crate::sources::form::{Filter, Form};
use crate::sources::meaning;

pub struct Reader;

const LONLAT: &str = "EPSG:4326";
const NAMED: &str = ".parquet";
const HEADER: u64 = 4 * 1024;
const LONGEST_HEADER: u64 = 1024 * 1024;
const READ_AT_ONCE: u64 = 128 * 1024;
const WORTH_BRIDGING: u64 = 32 * 1024;
const LARGEST_REQUEST: u64 = 16 * 1024 * 1024;
const TRAILER: u64 = 8;
const MOST_FILES: usize = 40;
const DEEPEST: usize = 3;

type Span = Range<u64>;

fn short(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    hex::encode(&digest.as_ref()[..8])
}

fn joined_up(mut spans: Vec<Span>, bridge: u64) -> Vec<Span> {
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for span in spans {
        match out.last_mut() {
            Some(last) if span.start <= last.end + bridge => last.end = last.end.max(span.end),
            _ => out.push(span),
        }
    }
    out
}

fn total(spans: &[Span]) -> u64 {
    spans.iter().map(|s| s.end - s.start).sum()
}

fn not_yet(what: &str) -> ParquetError {
    ParquetError::General(what.to_owned())
}

struct Pieces {
    folder: PathBuf,
    size: u64,
    held: Mutex<BTreeMap<(u64, u64), Option<Bytes>>>,
    used: Mutex<Vec<Span>>,
    wanted: Mutex<Option<Span>>,
    header_at: Mutex<Option<Span>>,
}

impl Pieces {
    fn new(folder: PathBuf, size: u64) -> Pieces {
        let names = std::fs::read_dir(&folder).into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok());
        let held = names.filter_map(|name| {
            let (start, end) = name.split_once('-')?;
            Some(((start.parse().ok()?, end.parse().ok()?), None))
        }).collect();
        Pieces { folder, size, held: Mutex::new(held), used: Mutex::default(), wanted: Mutex::default(), header_at: Mutex::default() }
    }

    fn loaded(&self, key: (u64, u64)) -> Option<Bytes> {
        let mut held = self.held.lock().unwrap();
        if let Some(bytes) = held.get(&key)? {
            return Some(bytes.clone());
        }
        let read = std::fs::read(self.folder.join(format!("{}-{}", key.0, key.1))).ok().filter(|b| b.len() as u64 == key.1 - key.0).map(Bytes::from);
        match &read {
            Some(bytes) => held.insert(key, Some(bytes.clone())),
            None => held.remove(&key),
        };
        read
    }

    fn holding(&self, start: u64) -> Option<(u64, u64)> {
        self.held.lock().unwrap().keys().filter(|(s, e)| *s <= start && start < *e).max_by_key(|(_, e)| *e).copied()
    }

    fn holds(&self, span: &Span) -> bool {
        self.holding(span.start).is_some_and(|(_, end)| end >= span.end)
    }

    fn from(&self, start: u64) -> Option<Bytes> {
        loop {
            let key = self.holding(start)?;
            if let Some(bytes) = self.loaded(key) {
                return Some(bytes.slice((start - key.0) as usize..));
            }
        }
    }

    fn cut(&self, span: Span) -> Option<Bytes> {
        let length = (span.end - span.start) as usize;
        let bytes = self.from(span.start).filter(|b| b.len() >= length)?.slice(..length);
        self.used.lock().unwrap().push(span);
        Some(bytes)
    }

    fn keep(&self, span: Span, bytes: Bytes) {
        let name = format!("{}-{}", span.start, span.end);
        let partial = self.folder.join(format!("{name}.{}.part", std::process::id()));
        if std::fs::write(&partial, &bytes).is_ok() {
            let _ = std::fs::rename(&partial, self.folder.join(name));
        }
        self.held.lock().unwrap().insert((span.start, span.end), Some(bytes));
    }

    fn used(&self) -> Vec<Span> {
        self.used.lock().unwrap().clone()
    }
}

impl Length for Pieces {
    fn len(&self) -> u64 {
        self.size
    }
}

impl ChunkReader for Pieces {
    type T = bytes::buf::Reader<Bytes>;

    fn get_read(&self, start: u64) -> Read<Self::T> {
        match self.from(start) {
            Some(bytes) => {
                let seen = start..start + HEADER.min(bytes.len() as u64);
                self.used.lock().unwrap().push(seen);
                *self.header_at.lock().unwrap() = Some(start..start + bytes.len() as u64);
                Ok(bytes.reader())
            }
            None => {
                *self.wanted.lock().unwrap() = Some(start..(start + HEADER).min(self.size));
                Err(not_yet("header"))
            }
        }
    }

    fn get_bytes(&self, start: u64, length: usize) -> Read<Bytes> {
        let span = start..start + length as u64;
        self.cut(span.clone()).ok_or_else(|| {
            *self.wanted.lock().unwrap() = Some(span);
            not_yet("page")
        })
    }
}

struct Remote<'a> {
    server: &'a Server<'a>,
    url: String,
    pieces: Arc<Pieces>,
}

impl Remote<'_> {
    fn open<'a>(server: &'a Server<'a>, url: &str, release: &Path) -> Result<Remote<'a>, Fault> {
        let about = server.standing(url)?;
        let size = about.size.ok_or_else(|| Fault::Failed(format!("{url} · {}", tr("de server zegt niet hoe groot dit bestand is", "the server does not say how large this file is"))))?;
        let folder = release.join(short(url));
        let stamp = format!("{size} {}", about.etag.or(about.modified).unwrap_or_default());
        let kept_stamp = folder.join("stamp");
        if std::fs::read_to_string(&kept_stamp).ok().as_ref() != Some(&stamp) {
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&kept_stamp, &stamp)).map_err(|e| e.to_string())?;
        }
        Ok(Remote { server, url: url.to_owned(), pieces: Arc::new(Pieces::new(folder, size)) })
    }

    fn missing(&self, spans: &[Span]) -> Vec<Span> {
        joined_up(spans.iter().filter(|s| !self.pieces.holds(s)).cloned().collect(), WORTH_BRIDGING)
    }

    fn get(&self, spans: &[Span]) -> Result<(), Fault> {
        for span in self.missing(spans) {
            let mut bytes = Vec::with_capacity((span.end - span.start) as usize);
            let mut at = span.start;
            while at < span.end {
                let to = (at + LARGEST_REQUEST).min(span.end);
                bytes.extend(self.server.part(&self.url, at, to - 1)?);
                at = to;
            }
            self.pieces.keep(span, bytes.into());
        }
        Ok(())
    }

    fn with<T>(&self, work: impl Fn(&Arc<Pieces>) -> Read<T>) -> Result<T, Fault> {
        loop {
            self.pieces.header_at.lock().unwrap().take();
            let error = match work(&self.pieces) {
                Ok(found) => return Ok(found),
                Err(error) => error,
            };
            let wanted = self.pieces.wanted.lock().unwrap().take();
            let cut_off = || {
                let seen = self.pieces.header_at.lock().unwrap().clone()?;
                let length = seen.end - seen.start;
                let longer = seen.start..(seen.start + (length * 16).max(HEADER)).min(self.pieces.size);
                (length < LONGEST_HEADER && longer.end > seen.end).then_some(longer)
            };
            match wanted.or_else(cut_off) {
                Some(span) => self.get(&[span])?,
                None => return Err(Fault::Failed(format!("{} · Parquet: {error}", self.url))),
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Step {
    In(String),
    If(i16),
    Each(i16),
}

struct Leaf {
    name: String,
    steps: Vec<Step>,
}

fn leaves(root: &Type) -> Vec<Leaf> {
    fn is_list(node: &Type) -> bool {
        let info = node.get_basic_info();
        matches!(info.logical_type_ref(), Some(LogicalType::List)) || info.converted_type() == ConvertedType::LIST
    }
    fn walk(node: &Type, named: bool, mut steps: Vec<Step>, mut defined: i16, out: &mut Vec<Leaf>) {
        if named {
            steps.push(Step::In(node.name().to_owned()));
        }
        match node.get_basic_info().repetition() {
            Repetition::REQUIRED => {}
            Repetition::OPTIONAL => {
                defined += 1;
                steps.push(Step::If(defined));
            }
            Repetition::REPEATED => {
                defined += 1;
                steps.push(Step::Each(defined));
            }
        }
        if node.is_primitive() {
            let names: Vec<&str> = steps.iter().filter_map(|s| if let Step::In(name) = s { Some(name.as_str()) } else { None }).collect();
            out.push(Leaf { name: names.join("."), steps });
            return;
        }
        let single = match node.get_fields() {
            [one] => Some(one),
            _ => None,
        };
        match single.filter(|one| is_list(node) && one.get_basic_info().repetition() == Repetition::REPEATED) {
            Some(repeated) if repeated.is_primitive() || repeated.get_fields().len() != 1 => walk(repeated, false, steps, defined, out),
            Some(repeated) => {
                steps.push(Step::Each(defined + 1));
                walk(&repeated.get_fields()[0], false, steps, defined + 1, out);
            }
            None => node.get_fields().iter().for_each(|child| walk(child, true, steps.clone(), defined, out)),
        }
    }
    let mut out = Vec::new();
    root.get_fields().iter().for_each(|field| walk(field, true, Vec::new(), 0, &mut out));
    out
}

fn put(at: &mut Json, steps: &[Step], defined: i16, turns: &[usize], value: Json) {
    match steps.split_first() {
        None => *at = value,
        Some((Step::If(needed) | Step::Each(needed), _)) if defined < *needed => {
            if matches!(steps[0], Step::Each(_)) && at.is_null() {
                *at = json!([]);
            }
        }
        Some((Step::If(_), rest)) => put(at, rest, defined, turns, value),
        Some((Step::In(name), rest)) => {
            if !at.is_object() {
                *at = json!({});
            }
            put(&mut at[name.as_str()], rest, defined, turns, value);
        }
        Some((Step::Each(_), rest)) => {
            if !at.is_array() {
                *at = json!([]);
            }
            let (turn, later) = turns.split_first().map_or((0, turns), |(t, l)| (*t, l));
            if let Some(items) = at.as_array_mut() {
                if items.len() <= turn {
                    items.resize(turn + 1, Json::Null);
                }
                put(&mut items[turn], rest, defined, later, value);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Pick {
    In(String),
    Where(Vec<Condition>),
}

#[derive(Clone, Debug, PartialEq)]
struct Condition {
    path: Vec<String>,
    is: bool,
    value: Option<String>,
}

impl Condition {
    fn holds(&self, item: &Json) -> bool {
        let said = self.path.iter().try_fold(item, |at, name| at.get(name)).unwrap_or(&Json::Null);
        let same = match (&self.value, said) {
            (Some(value), Json::Array(items)) => items.iter().any(|item| meaning::text(item).as_ref() == Some(value)),
            (Some(value), one) => meaning::text(one).as_ref() == Some(value),
            (None, _) => is_empty(said),
        };
        same == self.is
    }
}

fn is_empty(said: &Json) -> bool {
    match said {
        Json::Array(items) => items.is_empty(),
        Json::Object(fields) => fields.is_empty(),
        one => meaning::text(one).is_none(),
    }
}

fn picks(field: &str) -> Vec<Pick> {
    let names = |text: &str| text.split('.').filter(|n| !n.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut rest = field;
    while let Some((before, after)) = rest.split_once('[') {
        let entered: Vec<Pick> = names(before).into_iter().map(Pick::In).collect();
        let same_list = entered.is_empty();
        out.extend(entered);
        let (condition, onward) = after.split_once(']').unwrap_or((after, ""));
        if let Some((path, value)) = condition.split_once('=') {
            let (path, is) = path.strip_suffix('!').map_or((path, true), |p| (p, false));
            let condition = Condition { path: names(path), is, value: Some(value.to_owned()).filter(|v| v != "null") };
            match out.last_mut() {
                Some(Pick::Where(conditions)) if same_list => conditions.push(condition),
                _ => out.push(Pick::Where(vec![condition])),
            }
        }
        rest = onward;
    }
    out.extend(names(rest).into_iter().map(Pick::In));
    out
}

fn found<'j>(at: &'j Json, picks: &[Pick]) -> Option<&'j Json> {
    picks.iter().try_fold(at, |at, pick| match pick {
        Pick::In(name) => at.get(name),
        Pick::Where(conditions) => at.as_array()?.iter().find(|item| conditions.iter().all(|condition| condition.holds(item))),
    })
}

fn columns_of(picks: &[Pick]) -> Vec<String> {
    let mut at: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for pick in picks {
        match pick {
            Pick::In(name) => at.push(name),
            Pick::Where(conditions) => out.extend(conditions.iter().map(|c| at.iter().copied().chain(c.path.iter().map(String::as_str)).collect::<Vec<_>>().join("."))),
        }
    }
    out.push(at.join("."));
    out
}

struct Wanted {
    name: String,
    picks: Vec<Pick>,
    leaves: BTreeSet<usize>,
}

fn told_day(days: i64) -> Json {
    chrono::DateTime::from_timestamp(days * 86_400, 0).map_or(Json::Null, |d| json!(d.format("%Y-%m-%d").to_string()))
}

fn told_moment(micros: i64) -> Json {
    chrono::DateTime::from_timestamp_micros(micros).map_or(Json::Null, |d| json!(d.format("%Y-%m-%dT%H:%M:%SZ").to_string()))
}

fn scale_of(column: &ColumnDescriptor) -> Option<i32> {
    match column.logical_type_ref() {
        Some(LogicalType::Decimal(decimal)) => Some(decimal.scale),
        _ => (column.converted_type() == ConvertedType::DECIMAL).then(|| column.type_scale()),
    }
}

fn told_whole(n: i64, column: &ColumnDescriptor) -> Json {
    if let Some(scale) = scale_of(column) {
        return json!(n as f64 / 10f64.powi(scale));
    }
    match (column.logical_type_ref(), column.converted_type()) {
        (Some(LogicalType::Date), _) | (None, ConvertedType::DATE) => told_day(n),
        (Some(LogicalType::Timestamp(at)), _) => told_moment(match at.unit {
            TimeUnit::MILLIS => n.saturating_mul(1000),
            TimeUnit::MICROS => n,
            TimeUnit::NANOS => n / 1000,
        }),
        (None, ConvertedType::TIMESTAMP_MILLIS) => told_moment(n.saturating_mul(1000)),
        (None, ConvertedType::TIMESTAMP_MICROS) => told_moment(n),
        (Some(LogicalType::Integer(whole)), _) if !whole.is_signed => if whole.bit_width == 64 { json!(n as u64) } else { json!(n as u32) },
        _ => json!(n),
    }
}

fn told_bytes(bytes: &[u8], column: &ColumnDescriptor) -> Json {
    if let Some(scale) = scale_of(column) {
        let negative = bytes.first().is_some_and(|b| b & 0x80 != 0);
        let whole = bytes.iter().fold(if negative { -1i128 } else { 0 }, |n, b| (n << 8) | i128::from(*b));
        return json!(whole as f64 / 10f64.powi(scale));
    }
    if let (Some(LogicalType::Uuid), Ok(id)) = (column.logical_type_ref(), uuid::Uuid::from_slice(bytes)) {
        return json!(id.to_string());
    }
    std::str::from_utf8(bytes).map_or(Json::Null, |text| json!(text))
}

fn runs(rows: &[usize]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for row in rows {
        match out.last_mut() {
            Some(last) if last.end == *row => last.end += 1,
            _ => out.push(*row..*row + 1),
        }
    }
    out
}

struct Cell {
    row: usize,
    repeated: i16,
    defined: i16,
    value: Json,
}

fn cells(pieces: &Arc<Pieces>, meta: &ParquetMetaData, group: usize, column: usize, rows: &[usize], shapes: bool) -> Read<Vec<Cell>> {
    let of = meta.row_group(group);
    let chunk = of.column(column);
    let descriptor = chunk.column_descr_ptr();
    let pages = SerializedPageReader::new(pieces.clone(), chunk, of.num_rows() as usize, None)?;
    let mut out: Vec<Cell> = Vec::with_capacity(rows.len());
    let mut read = 0;
    macro_rules! read_with {
        ($reader:expr, $told:expr) => {{
            let mut reader = $reader;
            let mut at = 0;
            for run in runs(rows) {
                reader.skip_records(run.start - at)?;
                let mut left = run.len();
                while left > 0 {
                    let (mut defined, mut repeated, mut values) = (Vec::new(), Vec::new(), Vec::new());
                    let (records, _, levels) = reader.read_records(left, Some(&mut defined), Some(&mut repeated), &mut values)?;
                    if records == 0 {
                        return Err(ParquetError::EOF("rows".into()));
                    }
                    let mut values = values.iter();
                    for i in 0..levels {
                        let repeated = repeated.get(i).copied().unwrap_or(0);
                        let defined = defined.get(i).copied().unwrap_or(descriptor.max_def_level());
                        read += usize::from(repeated == 0);
                        let value = if defined == descriptor.max_def_level() { values.next().map_or(Json::Null, $told) } else { Json::Null };
                        out.push(Cell { row: read - 1, repeated, defined, value });
                    }
                    left -= records;
                }
                at = run.end;
            }
        }};
    }
    let bytes = |bytes: &[u8]| if shapes { file::package_shape(bytes).unwrap_or(Json::Null) } else { told_bytes(bytes, &descriptor) };
    match get_column_reader(descriptor.clone(), Box::new(pages)) {
        ColumnReader::BoolColumnReader(r) => read_with!(r, |v| json!(v)),
        ColumnReader::Int32ColumnReader(r) => read_with!(r, |v| told_whole(i64::from(*v), &descriptor)),
        ColumnReader::Int64ColumnReader(r) => read_with!(r, |v| told_whole(*v, &descriptor)),
        ColumnReader::Int96ColumnReader(r) => read_with!(r, |v| told_moment(v.to_millis().saturating_mul(1000))),
        ColumnReader::FloatColumnReader(r) => read_with!(r, |v| v.to_string().parse::<f64>().map_or(Json::Null, |v| json!(v))),
        ColumnReader::DoubleColumnReader(r) => read_with!(r, |v| json!(v)),
        ColumnReader::ByteArrayColumnReader(r) => read_with!(r, |v| bytes(v.data())),
        ColumnReader::FixedLenByteArrayColumnReader(r) => read_with!(r, |v| bytes(v.data())),
    }
    Ok(out)
}

fn pages_with(pieces: &Arc<Pieces>, meta: &ParquetMetaData, group: usize, column: usize, rows: &[usize]) -> Read<Vec<Span>> {
    let of = meta.row_group(group);
    let chunk = of.column(column);
    let (start, length) = chunk.byte_range();
    let whole = start..start + length;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    if length <= READ_AT_ONCE {
        return Ok(vec![whole]);
    }
    let mut reader = SerializedPageReader::new(pieces.clone(), chunk, of.num_rows() as usize, None)?;
    let flat = chunk.column_descr().max_rep_level() == 0;
    let mut pages: Vec<(u64, bool)> = Vec::new();
    let mut row = 0;
    while let Some(page) = reader.peek_next_page()? {
        let at = pieces.header_at.lock().unwrap().as_ref().map_or(start, |seen| seen.start);
        if page.is_dict {
            pages.push((at, true));
        } else {
            let Some(count) = page.num_rows.or(page.num_levels.filter(|_| flat)) else { return Ok(vec![whole]) };
            let next = rows.partition_point(|r| *r < row);
            pages.push((at, rows.get(next).is_some_and(|r| *r < row + count)));
            row += count;
        }
        reader.skip_next_page()?;
    }
    let ends = pages.iter().skip(1).map(|(at, _)| *at).chain([whole.end]);
    Ok(pages.iter().zip(ends).filter(|((_, needed), _)| *needed).map(|((at, _), end)| *at..end).collect())
}

fn meets(a: [f64; 4], b: [f64; 4]) -> bool {
    let across = if a[0] > a[2] { a[0] <= b[2] || a[2] >= b[0] } else { a[0] <= b[2] && a[2] >= b[0] };
    across && a[1] <= b[3] && a[3] >= b[1]
}

fn ends(statistics: &Statistics) -> Option<(f64, f64)> {
    match statistics {
        Statistics::Double(s) => Some((*s.min_opt()?, *s.max_opt()?)),
        Statistics::Float(s) => Some((f64::from(*s.min_opt()?), f64::from(*s.max_opt()?))),
        _ => None,
    }
}

struct Opened<'a> {
    remote: Remote<'a>,
    meta: Arc<ParquetMetaData>,
    leaves: Vec<Leaf>,
    shape: usize,
    around: Option<[usize; 4]>,
    crs: String,
}

fn crs_said(geometry: &Json) -> Option<String> {
    let Some(said) = geometry.get("crs") else { return Some(LONLAT.into()) };
    let id = &said["id"];
    let code = meaning::text(&id["code"])?;
    match id["authority"].as_str()?.to_ascii_uppercase().as_str() {
        "OGC" if code.eq_ignore_ascii_case("CRS84") => Some(LONLAT.into()),
        authority => Some(crs::normalize(&format!("{authority}:{code}"))),
    }
}

impl<'a> Opened<'a> {
    fn new(server: &'a Server<'a>, url: &str, release: &Path) -> Result<Opened<'a>, Fault> {
        let wrong = |why: &str| Fault::Failed(format!("{url} · {why}"));
        let not_parquet = || wrong(tr("geen Parquet-bestand", "not a Parquet file"));
        let remote = Remote::open(server, url, release)?;
        let size = remote.pieces.size;
        let read = |span: Span| remote.get(std::slice::from_ref(&span)).and_then(|()| remote.pieces.cut(span).ok_or_else(not_parquet));
        let trailer = read(size.checked_sub(TRAILER).ok_or_else(not_parquet)?..size)?;
        if &trailer[4..] != b"PAR1" {
            return Err(not_parquet());
        }
        let length = u64::from(u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]));
        let footer = read(size.checked_sub(TRAILER + length).ok_or_else(not_parquet)?..size - TRAILER)?;
        let meta = ParquetMetaDataReader::decode_metadata(&footer).map_err(|e| wrong(&format!("Parquet: {e}")))?;
        let geo = meta.file_metadata().key_value_metadata().into_iter().flatten().find(|pair| pair.key == "geo").and_then(|pair| serde_json::from_str::<Json>(pair.value.as_deref()?).ok())
            .ok_or_else(|| wrong(tr("dit Parquet-bestand zegt niet welke kolom de geometrie is (geen GeoParquet)", "this Parquet file does not say which column is the geometry (not GeoParquet)")))?;
        let column = geo["primary_column"].as_str().unwrap_or("geometry");
        let geometry = &geo["columns"][column];
        if let Some(other) = geometry["encoding"].as_str().filter(|e| *e != "WKB") {
            return Err(wrong(&format!("{} {other}; {}", tr("de geometrie staat als", "the geometry is written as"), tr("alleen WKB wordt gelezen", "only WKB is read"))));
        }
        let leaves = leaves(meta.file_metadata().schema_descr().root_schema());
        let at = |name: &str| leaves.iter().position(|l| l.name == name);
        let shape = at(column).ok_or_else(|| wrong(&format!("{column} · {}", tr("kolom ontbreekt", "column is missing"))))?;
        let sides = ["xmin", "ymin", "xmax", "ymax"];
        let said = |side: &str| {
            let path: Vec<&str> = geometry["covering"]["bbox"][side].as_array()?.iter().filter_map(Json::as_str).collect();
            at(&path.join("."))
        };
        let by_form = |side: &str| at(&format!("{}.{side}", server.form.catalogue.as_ref()?.extent.as_ref()?));
        let around: Option<Vec<usize>> = sides.iter().map(|side| said(side).or_else(|| by_form(side))).collect();
        let crs = server.form.crs.clone().or_else(|| crs_said(geometry))
            .ok_or_else(|| wrong(tr("het bestand noemt geen stelsel met een code; zet crs in het formulier", "the file names no CRS with a code; set crs in the form")))?;
        Ok(Opened { around: around.and_then(|a| a.try_into().ok()), shape, crs, meta: Arc::new(meta), leaves, remote })
    }

    fn chunk(&self, group: usize, column: usize) -> Span {
        let (start, length) = self.meta.row_group(group).column(column).byte_range();
        start..start + length
    }

    fn groups_near(&self, bbox: [f64; 4]) -> Vec<usize> {
        let near = |group: &usize| {
            let Some(around) = self.around else { return true };
            let of = self.meta.row_group(*group);
            let side = |i: usize| of.column(around[i]).statistics().and_then(ends);
            match (side(0), side(1), side(2), side(3)) {
                (Some((w, _)), Some((s, _)), Some((_, e)), Some((_, n))) => meets([w, s, e, n], bbox),
                _ => true,
            }
        };
        (0..self.meta.num_row_groups()).filter(near).collect()
    }

    fn values(&self, group: usize, column: usize, rows: &[usize]) -> Result<Vec<Cell>, Fault> {
        self.remote.with(|pieces| cells(pieces, &self.meta, group, column, rows, column == self.shape))
    }

    fn rows_near(&self, group: usize, bbox: [f64; 4]) -> Result<Vec<usize>, Fault> {
        let all: Vec<usize> = (0..self.meta.row_group(group).num_rows() as usize).collect();
        let Some(around) = self.around else { return Ok(all) };
        let mut sides: Vec<Vec<f64>> = Vec::new();
        for column in around {
            sides.push(self.values(group, column, &all)?.into_iter().map(|c| c.value.as_f64().unwrap_or(f64::NAN)).collect());
        }
        Ok(all.into_iter().filter(|r| meets([sides[0][*r], sides[1][*r], sides[2][*r], sides[3][*r]], bbox)).collect())
    }

    fn wanted(&self, name: &str) -> Option<Wanted> {
        let picks = picks(name);
        let under = |column: &String, leaf: &str| leaf.strip_prefix(column.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        let mut leaves = BTreeSet::new();
        for column in columns_of(&picks) {
            let before = leaves.len();
            leaves.extend((0..self.leaves.len()).filter(|i| under(&column, &self.leaves[*i].name)));
            if leaves.len() == before && !leaves.iter().any(|i: &usize| under(&column, &self.leaves[*i].name)) {
                return None;
            }
        }
        Some(Wanted { name: name.to_owned(), picks, leaves })
    }

    fn plain_fields(&self) -> Vec<(String, Vec<usize>)> {
        let mut out: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, leaf) in self.leaves.iter().enumerate() {
            if i == self.shape || self.around.is_some_and(|a| a.contains(&i)) {
                continue;
            }
            let to_list = leaf.steps.iter().take_while(|s| !matches!(s, Step::Each(_)));
            let name = to_list.filter_map(|s| if let Step::In(name) = s { Some(name.as_str()) } else { None }).collect::<Vec<_>>().join(".");
            match out.iter_mut().find(|(known, _)| *known == name) {
                Some((_, leaves)) => leaves.push(i),
                None => out.push((name, vec![i])),
            }
        }
        out
    }

    fn records(&self, group: usize, rows: &[usize], columns: &BTreeSet<usize>) -> Result<Vec<Json>, Fault> {
        let mut records = vec![Json::Null; rows.len()];
        for column in columns {
            let mut turns: Vec<usize> = Vec::new();
            for cell in self.values(group, *column, rows)? {
                let deepest = usize::try_from(self.meta.row_group(group).column(*column).column_descr().max_rep_level()).unwrap_or(0);
                turns.resize(deepest, 0);
                match usize::try_from(cell.repeated).unwrap_or(0).checked_sub(1) {
                    None => turns.fill(0),
                    Some(level) => {
                        turns[level] += 1;
                        turns[level + 1..].fill(0);
                    }
                }
                put(&mut records[cell.row], &self.leaves[*column].steps, cell.defined, &turns, cell.value);
            }
        }
        Ok(records)
    }
}

fn is_parquet(link: &Json) -> bool {
    link["type"].as_str().is_some_and(|t| t.contains("parquet")) || link["href"].as_str().is_some_and(|h| h.split(['?', '#']).next().is_some_and(|h| h.ends_with(NAMED)))
}

fn linked(page: &Json, from: &str, rel: &str) -> Vec<(String, Json)> {
    page["links"].as_array().into_iter().flatten().filter(|l| l["rel"] == rel).filter_map(|l| Some((http::joined(from, l["href"].as_str()?)?, l.clone()))).collect()
}

fn called(address: &str) -> &str {
    let path = address.split(['?', '#']).next().unwrap_or(address);
    let folder = path.strip_suffix("/catalog.json").or(path.strip_suffix("/collection.json")).unwrap_or(path);
    let name = folder.rsplit('/').next().unwrap_or(folder);
    name.strip_suffix(".json").unwrap_or(name)
}

struct Catalogue<'a> {
    server: &'a Server<'a>,
    release: Option<String>,
    folder: PathBuf,
    start: String,
}

impl<'a> Catalogue<'a> {
    fn open(server: &'a Server<'a>) -> Result<Catalogue<'a>, Fault> {
        let url = &server.form.url;
        let kept = file::folder_for(url).join("parts");
        let (start, release) = match server.form.catalogue.as_ref().and_then(|c| c.newest.as_ref()) {
            Some(mark) => {
                let page = server.json(url)?;
                let newest = linked(&page, url, "child").into_iter().find(|(_, link)| link[mark] == true)
                    .ok_or_else(|| Fault::Failed(format!("{url} · {mark} · {}", tr("geen uitgave in deze catalogus draagt dit kenmerk; catalogue.newest klopt niet meer", "no release in this catalogue carries this mark; catalogue.newest is no longer right"))))?;
                let name = newest.1["title"].as_str().unwrap_or_else(|| called(&newest.0)).to_owned();
                (newest.0, Some(name))
            }
            None => (url.clone(), None),
        };
        let folder = kept.join(short(&start));
        for old in std::fs::read_dir(&kept).into_iter().flatten().filter_map(Result::ok).map(|e| e.path()).filter(|p| *p != folder) {
            let _ = std::fs::remove_dir_all(old);
        }
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        Ok(Catalogue { server, release, folder, start })
    }

    fn page(&self, url: &str) -> Result<Json, Fault> {
        if self.release.is_none() {
            return self.server.json(url);
        }
        let kept = self.folder.join(format!("{}.json", short(url)));
        if let Some(page) = std::fs::read(&kept).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            return Ok(page);
        }
        let page = self.server.json(url)?;
        let _ = std::fs::write(kept, page.to_string());
        Ok(page)
    }

    fn collection(&self) -> Result<(String, Json), Fault> {
        let layer = &self.server.layer.name;
        if self.start.split(['?', '#']).next().is_some_and(|p| p.ends_with(NAMED)) {
            return Ok((self.start.clone(), json!({"id": called(&self.start), "assets": {"data": {"href": self.start, "type": "parquet"}}})));
        }
        let (mut url, mut page) = (self.start.clone(), self.page(&self.start)?);
        for step in layer.split('/') {
            if page["type"] == "Collection" {
                break;
            }
            let children = linked(&page, &url, "child");
            let names: Vec<&str> = children.iter().map(|(to, _)| called(to)).collect();
            url = children.iter().find(|(to, link)| called(to) == step || link["title"] == step).map(|(to, _)| to.clone())
                .ok_or_else(|| Fault::Failed(format!("{layer} · {step} · {} {}", tr("niet in deze catalogus; hij kent", "not in this catalogue; it knows"), names.join(", "))))?;
            page = self.page(&url)?;
        }
        Ok((url, page))
    }

    fn collections(&self) -> Result<Vec<(String, Json)>, Fault> {
        fn walk(catalogue: &Catalogue, url: &str, name: &str, depth: usize, out: &mut Vec<(String, Json)>) -> Result<(), Fault> {
            let page = catalogue.page(url)?;
            if page["type"] == "Collection" {
                out.push((name.to_owned(), page));
                return Ok(());
            }
            for (to, _) in linked(&page, url, "child").into_iter().filter(|_| depth < DEEPEST) {
                let inner = if name.is_empty() { called(&to).to_owned() } else { format!("{name}/{}", called(&to)) };
                walk(catalogue, &to, &inner, depth + 1, out)?;
            }
            Ok(())
        }
        let mut out = Vec::new();
        walk(self, &self.start, "", 0, &mut out)?;
        Ok(out)
    }

    fn files(&self, url: &str, collection: &Json, near: &dyn Fn([f64; 4]) -> bool, most: usize) -> Result<(Vec<String>, Option<String>), Fault> {
        let asset = |page: &Json, from: &str| page["assets"].as_object().into_iter().flat_map(Map::values).find(|a| is_parquet(a)).and_then(|a| http::joined(from, a["href"].as_str()?));
        if let Some(whole) = asset(collection, url) {
            return Ok((vec![whole], date(&collection["updated"])));
        }
        let corners = |b: &Json| -> Option<[f64; 4]> {
            let b: Vec<f64> = b.as_array()?.iter().filter_map(Json::as_f64).collect();
            match b[..] {
                [w, s, e, n] => Some([w, s, e, n]),
                [w, s, _, e, n, _] => Some([w, s, e, n]),
                _ => None,
            }
        };
        let items = linked(collection, url, "item");
        let boxes: Vec<Option<[f64; 4]>> = collection["extent"]["spatial"]["bbox"].as_array().into_iter().flatten().skip(1).map(corners).collect();
        let listed = boxes.len() == items.len();
        let chosen: Vec<(usize, &(String, Json))> = items.iter().enumerate().filter(|(i, _)| !listed || boxes[*i].is_none_or(near)).collect();
        if chosen.len() > MOST_FILES && most > MOST_FILES {
            return Err(format!("{} {}", chosen.len(), tr("bestanden raken het gebied, of de catalogus zegt niet waar ze liggen; maak het gebied kleiner", "files touch the area, or the catalogue does not say where they lie; make the area smaller")).into());
        }
        let (mut files, mut day) = (Vec::new(), None);
        for (i, (at, _)) in chosen {
            let item = self.page(at)?;
            let lies = corners(&item["bbox"]);
            let as_listed = |a: [f64; 4], b: [f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
            if listed && lies.zip(boxes[i]).is_some_and(|(a, b)| !as_listed(a, b)) {
                return Err(format!("{at} · {}", tr("ligt ergens anders dan de lijst van de catalogus zegt; de lijst is niet te vertrouwen", "lies elsewhere than the catalogue's list says; the list cannot be trusted")).into());
            }
            if lies.is_none_or(near) {
                files.extend(asset(&item, at));
                day = date(&item["properties"]["datetime"]).or(day);
            }
            if files.len() >= most {
                break;
            }
        }
        Ok((files, day))
    }
}

struct Chosen {
    file: usize,
    group: usize,
    rows: Vec<usize>,
}

struct Extract<'a> {
    server: &'a Server<'a>,
    files: Vec<Opened<'a>>,
    fields: Option<BTreeSet<String>>,
    crs: String,
    release: Option<String>,
    updated: Option<String>,
    dropped: RefCell<BTreeMap<String, [usize; 2]>>,
    nowhere: u64,
}

fn fields_of(form: &Form, layer: &str) -> Option<BTreeSet<String>> {
    let mut fields = form.meaning(layer)?.fields_read();
    fields.extend(form.filter.iter().chain(form.layer(layer).into_iter().flat_map(|l| &l.filter)).map(|f| f.field.clone()));
    Some(fields)
}

impl Extract<'_> {
    fn wanted(&self, file: &Opened) -> Vec<Wanted> {
        match &self.fields {
            Some(names) => names.iter().filter_map(|name| file.wanted(name)).collect(),
            None => file.plain_fields().into_iter().map(|(name, leaves)| Wanted { picks: picks(&name), name, leaves: leaves.into_iter().collect() }).collect(),
        }
    }

    fn near(&self, bbox: [f64; 4]) -> Result<Vec<Chosen>, Fault> {
        let filters = self.server.filters();
        let mut out = Vec::new();
        for (at, file) in self.files.iter().enumerate() {
            let groups = file.groups_near(bbox);
            let tested: Vec<(&Filter, Wanted)> = filters.iter().filter_map(|f| Some((*f, file.wanted(&f.field)?))).collect();
            let columns: BTreeSet<usize> = tested.iter().flat_map(|(_, w)| w.leaves.iter().copied()).collect();
            let sides: Vec<Span> = groups.iter().flat_map(|g| file.around.into_iter().flatten().map(|c| file.chunk(*g, c))).collect();
            file.remote.get(&sides)?;
            for group in groups {
                if self.server.cancelled() {
                    return Err(Fault::Cancelled);
                }
                let mut rows = file.rows_near(group, bbox)?;
                if !columns.is_empty() && !rows.is_empty() {
                    file.remote.get(&self.spans(file, group, &rows, &columns)?)?;
                    let records = file.records(group, &rows, &columns)?;
                    let kept = |record: &Json| tested.iter().all(|(filter, wanted)| {
                        let raw = found(record, &wanted.picks).unwrap_or(&Json::Null);
                        let holds = passes(filter, raw);
                        if !holds {
                            let mut all = self.dropped.borrow_mut();
                            let [dropped, empty] = all.entry(filter.field.clone()).or_default();
                            *dropped += 1;
                            *empty += usize::from(raw.is_null() && filter.drops_empty());
                        }
                        holds
                    });
                    rows = rows.into_iter().zip(&records).filter(|(_, record)| kept(record)).map(|(row, _)| row).collect();
                }
                if !rows.is_empty() {
                    out.push(Chosen { file: at, group, rows });
                }
            }
        }
        Ok(out)
    }

    fn spans(&self, file: &Opened, group: usize, rows: &[usize], columns: &BTreeSet<usize>) -> Result<Vec<Span>, Fault> {
        let mut out = Vec::new();
        for column in columns {
            out.extend(file.remote.with(|pieces| pages_with(pieces, &file.meta, group, *column, rows))?);
        }
        Ok(out)
    }

    fn needed(&self, chosen: &[Chosen]) -> Result<(Vec<Vec<Span>>, u64, u64), Fault> {
        let mut spans: Vec<Vec<Span>> = self.files.iter().map(|_| Vec::new()).collect();
        for part in chosen {
            let file = &self.files[part.file];
            let columns = self.wanted(file).into_iter().flat_map(|w| w.leaves).chain([file.shape]).collect();
            spans[part.file].extend(self.spans(file, part.group, &part.rows, &columns)?);
        }
        let (mut whole, mut coming) = (0, 0);
        for (file, spans) in self.files.iter().zip(&spans) {
            let missing = file.remote.missing(spans);
            coming += total(&missing);
            whole += total(&joined_up(file.remote.pieces.used().into_iter().chain(spans.iter().cloned()).chain(missing).collect(), 0));
        }
        Ok((spans, whole, coming))
    }

    fn counted(&self, bbox: [f64; 4]) -> Result<Counted, Fault> {
        let chosen = self.near(bbox)?;
        let (_, whole, coming) = self.needed(&chosen)?;
        Ok(Counted { objects: Some(chosen.iter().map(|c| c.rows.len() as u64).sum()), bytes: Some(whole), coming: Some(coming), ..Counted::default() })
    }

    fn features(&mut self, bbox: [f64; 4], room: u64) -> Result<Part, Fault> {
        let mut chosen = self.near(bbox)?;
        let matched: u64 = chosen.iter().map(|c| c.rows.len() as u64).sum();
        let mut left = usize::try_from(room).unwrap_or(usize::MAX);
        for part in &mut chosen {
            part.rows.truncate(left);
            left -= part.rows.len();
        }
        let (spans, whole, coming) = self.needed(&chosen)?;
        self.server.tell(Counted { objects: Some(matched), bytes: Some(whole), coming: Some(coming), ..Counted::default() }.says());
        for (file, spans) in self.files.iter().zip(&spans) {
            file.remote.get(spans)?;
        }
        let mut features = Vec::new();
        self.nowhere = 0;
        for part in &chosen {
            if self.server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let file = &self.files[part.file];
            let wanted = self.wanted(file);
            let records = file.records(part.group, &part.rows, &wanted.iter().flat_map(|w| w.leaves.iter().copied()).collect())?;
            let shapes = file.values(part.group, file.shape, &part.rows)?;
            let read = shapes.len();
            let placed: Vec<(&Json, Json)> = records.iter().zip(shapes.into_iter().map(|shape| shape.value)).filter(|(_, shape)| !shape.is_null()).collect();
            self.nowhere += (read - placed.len()) as u64;
            features.extend(placed.into_iter().map(|(record, shape)| {
                let properties: Map<String, Json> = wanted.iter().map(|w| (w.name.clone(), found(record, &w.picks).cloned().unwrap_or(Json::Null))).collect();
                json!({"type": "Feature", "geometry": shape, "properties": properties})
            }));
        }
        let end = if matched > room { End::Capped } else { End::All };
        Ok(Part { features, matched: Some(matched - self.nowhere), end })
    }
}

fn extract<'a>(server: &'a Server<'a>, most: usize) -> Result<Extract<'a>, Fault> {
    let catalogue = Catalogue::open(server)?;
    let (url, collection) = catalogue.collection()?;
    let around = server.area.as_ref().and_then(Area::lonlat);
    let near = |b: [f64; 4]| around.is_none_or(|a| meets(b, a));
    let (files, updated) = catalogue.files(&url, &collection, &near, most)?;
    let files = files.iter().map(|url| Opened::new(server, url, &catalogue.folder)).collect::<Result<Vec<_>, _>>()?;
    let crs = files.first().map_or_else(|| LONLAT.to_owned(), |f| f.crs.clone());
    if let Some(other) = files.iter().find(|f| f.crs != crs) {
        return Err(format!("{crs} · {} · {}", other.crs, tr("de bestanden in dit gebied staan in verschillende stelsels", "the files in this area are in different systems")).into());
    }
    let release = catalogue.release.clone();
    Ok(Extract { server, files, fields: fields_of(server.form, &server.layer.name), crs, release, updated, dropped: RefCell::default(), nowhere: 0 })
}

fn described_columns(collection: &Json) -> BTreeMap<String, String> {
    collection["table:columns"].as_array().into_iter().flatten()
        .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["description"].as_str()?.to_owned()))).collect()
}

fn lonlat_extent(collection: &Json) -> Option<[f64; 4]> {
    let whole: Vec<f64> = collection["extent"]["spatial"]["bbox"][0].as_array()?.iter().filter_map(Json::as_f64).collect();
    whole.try_into().ok()
}

fn told_of(collection: &Json, release: Option<&String>) -> String {
    let words = ["title", "description", "license"].into_iter().filter_map(|k| collection[k].as_str()).map(str::to_owned);
    release.cloned().into_iter().chain(words).collect::<Vec<_>>().join("\n")
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let plain = address.split('#').next().unwrap_or(address);
        let one = plain.split('?').next().is_some_and(|p| p.to_ascii_lowercase().ends_with(NAMED)) || answer.is_some_and(|a| a.text.starts_with("PAR1"));
        let listing = || answer.is_some_and(|a| a.json["stac_version"].is_string() && a.text.contains(NAMED));
        (one || listing()).then(|| (plain.to_owned(), one.then(|| called(plain).to_owned())))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let catalogue = Catalogue::open(server)?;
        if catalogue.start.ends_with(NAMED) {
            return self.describe(server).map(|offered| vec![offered]);
        }
        Ok(catalogue.collections()?.into_iter().map(|(name, collection)| Offered {
            title: collection["title"].as_str().unwrap_or(&name).to_owned(),
            description: collection["description"].as_str().unwrap_or_default().to_owned(),
            extent: lonlat_extent(&collection),
            count: collection["table:row_count"].as_u64(),
            said: told_of(&collection, catalogue.release.as_ref()),
            name,
            ..Offered::default()
        }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let catalogue = Catalogue::open(server)?;
        let (url, collection) = catalogue.collection()?;
        let around = server.area.as_ref().and_then(Area::lonlat);
        let near = |b: [f64; 4]| around.is_none_or(|a| meets(b, a));
        let (files, _) = catalogue.files(&url, &collection, &near, 1)?;
        let first = files.first().ok_or_else(|| Fault::Failed(tr("deze laag heeft hier geen Parquet-bestand", "this layer has no Parquet file here").into()))?;
        let file = Opened::new(server, first, &catalogue.folder)?;
        let said = described_columns(&collection);
        let words = |name: &str| said.get(name.split(['.', '[']).next().unwrap_or(name)).cloned();
        let inside = |leaves: &[usize]| {
            let names: Vec<&str> = leaves.iter().map(|i| file.leaves[*i].name.as_str()).collect();
            (names.len() > 1).then(|| names.join(", "))
        };
        let numeric = |leaf: usize| {
            let column = file.meta.file_metadata().schema_descr().column(leaf);
            matches!(column.physical_type(), Physical::INT32 | Physical::INT64 | Physical::FLOAT | Physical::DOUBLE)
        };
        let plain = file.plain_fields().into_iter().map(|(name, leaves)| Field {
            description: words(&name).into_iter().chain(inside(&leaves)).reduce(|a, b| format!("{a}\n{b}")),
            number: leaves.len() == 1 && numeric(leaves[0]) && !file.leaves[leaves[0]].steps.iter().any(|s| matches!(s, Step::Each(_))),
            name,
            ..Field::default()
        });
        let picked = fields_of(server.form, &server.layer.name).unwrap_or_default().into_iter().filter(|name| name.contains('[')).filter_map(|name| {
            let wanted = file.wanted(&name)?;
            let last = *wanted.leaves.last()?;
            Some(Field { description: words(&name), number: wanted.leaves.len() == 1 && numeric(last), name, ..Field::default() })
        });
        Ok(Offered {
            name: server.layer.name.clone(),
            title: collection["title"].as_str().unwrap_or_else(|| called(first)).to_owned(),
            description: collection["description"].as_str().unwrap_or_default().to_owned(),
            crs: vec![file.crs.clone()],
            storage: Some(file.crs.clone()),
            extent: lonlat_extent(&collection),
            fields: plain.chain(picked).collect(),
            count: collection["table:row_count"].as_u64().or((files.len() == 1 && collection["links"].is_null()).then(|| file.meta.file_metadata().num_rows() as u64)),
            size: None,
            said: told_of(&collection, catalogue.release.as_ref()),
            identifier: None,
        })
    }

    fn count(&self, server: &Server) -> Option<Result<Counted, Fault>> {
        let counted = || {
            let extract = extract(server, usize::MAX)?;
            let mut all = Counted { objects: Some(0), bytes: Some(0), coming: Some(0), ..Counted::default() };
            for bbox in server.boxes(&extract.crs)? {
                all = all.with(extract.counted(bbox)?);
            }
            Ok(all)
        };
        Some(counted())
    }

    fn answers_about_a_whole_layer(&self) -> bool {
        false
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        Ok(Box::new(extract(server, usize::MAX)?))
    }
}

impl Session for Extract<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn north_first(&self) -> bool {
        false
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        Vec::new()
    }

    fn divisible(&self) -> bool {
        false
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        self.features(bbox, room).unwrap_or_else(|fault| Part { end: fault.into(), ..Part::default() })
    }

    fn notes(&self) -> Vec<Note> {
        let bytes = self.files.iter().map(|f| total(&joined_up(f.remote.pieces.used(), 0))).sum();
        let mut notes = vec![Note::ReadParts { release: self.release.clone(), bytes }];
        for (field, [dropped, empty]) in &*self.dropped.borrow() {
            notes.push(Note::FilteredHere { field: field.clone(), dropped: *dropped });
            if *empty > 0 {
                notes.push(Note::EmptyFiltered { field: field.clone(), count: Some(*empty as u64) });
            }
        }
        if self.nowhere > 0 {
            notes.push(Note::WithoutPosition { rows: self.nowhere });
        }
        notes
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }
}
