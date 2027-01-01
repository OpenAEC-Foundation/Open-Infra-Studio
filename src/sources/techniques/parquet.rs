use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::{Buf, Bytes};
use num_bigint::BigInt;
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
use super::ranges::{joined_up, total, Pieces, Remote, Span};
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
const TRAILER: u64 = 8;
const MOST_FILES: usize = 40;
const DEEPEST: usize = 3;
const ROWS_AT_ONCE: usize = 4096;
const FLOAT_IS_EXACT_TO: i64 = 1 << 53;

fn not_yet(what: &str) -> ParquetError {
    ParquetError::General(what.to_owned())
}

struct Chunks {
    pieces: Arc<Pieces>,
    wanted: Mutex<Option<Span>>,
    header_at: Mutex<Option<Span>>,
}

impl Length for Chunks {
    fn len(&self) -> u64 {
        self.pieces.size
    }
}

impl ChunkReader for Chunks {
    type T = bytes::buf::Reader<Bytes>;

    fn get_read(&self, start: u64) -> Read<Self::T> {
        match self.pieces.from(start) {
            Some(bytes) => {
                self.pieces.use_up(start..start + HEADER.min(bytes.len() as u64));
                *self.header_at.lock().unwrap() = Some(start..start + bytes.len() as u64);
                Ok(bytes.reader())
            }
            None => {
                *self.wanted.lock().unwrap() = Some(start..(start + HEADER).min(self.pieces.size));
                Err(not_yet("header"))
            }
        }
    }

    fn get_bytes(&self, start: u64, length: usize) -> Read<Bytes> {
        let span = start..start + length as u64;
        self.pieces.cut(span.clone()).ok_or_else(|| {
            *self.wanted.lock().unwrap() = Some(span);
            not_yet("page")
        })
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
    path: Vec<String>,
    steps: Vec<Step>,
}

fn names<'s>(steps: impl IntoIterator<Item = &'s Step>) -> Vec<String> {
    steps.into_iter().filter_map(|s| if let Step::In(name) = s { Some(name.clone()) } else { None }).collect()
}

impl Leaf {
    fn path_to_list(&self) -> Vec<String> {
        names(self.steps.iter().take_while(|s| !matches!(s, Step::Each(_))))
    }

    fn has_list_at(&self, depth: usize) -> bool {
        (0..self.steps.len()).any(|i| matches!(self.steps[i], Step::Each(_)) && names(&self.steps[..i]).len() == depth)
    }
}

fn leaves(root: &Type) -> Vec<Leaf> {
    fn is_list(node: &Type) -> bool {
        let info = node.get_basic_info();
        matches!(info.logical_type_ref(), Some(LogicalType::List | LogicalType::Map)) || matches!(info.converted_type(), ConvertedType::LIST | ConvertedType::MAP | ConvertedType::MAP_KEY_VALUE)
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
            let path = names(&steps);
            out.push(Leaf { name: path.join("."), path, steps });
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

fn is_list(leaves: &[Leaf], at: &[String]) -> bool {
    leaves.iter().any(|leaf| leaf.path.starts_with(at) && leaf.has_list_at(at.len()))
}

fn next_names<'t>(leaves: &[Leaf], at: &[String], text: &'t str) -> Vec<(Vec<String>, &'t str)> {
    let known: BTreeSet<&String> = leaves.iter().filter(|leaf| leaf.path.starts_with(at)).filter_map(|leaf| leaf.path.get(at.len())).collect();
    let mut fitting: Vec<_> = known.into_iter().filter_map(|name| Some(([at, std::slice::from_ref(name)].concat(), text.strip_prefix(name.as_str())?))).collect();
    fitting.sort_by_key(|(_, rest)| rest.len());
    fitting
}

fn condition<'t>(leaves: &[Leaf], list: &[String], at: &[String], text: &'t str) -> Option<(Condition, &'t str)> {
    let (is, value) = if let Some(value) = text.strip_prefix("!=") { (false, Some(value)) } else { (true, text.strip_prefix('=')) };
    if let Some((value, rest)) = value.and_then(|v| v.split_once(']')) {
        let value = Some(value.to_owned()).filter(|v| v != "null");
        return Some((Condition { path: at[list.len()..].to_vec(), is, value }, rest));
    }
    let inner = if at == list { text } else { text.strip_prefix('.').filter(|_| !is_list(leaves, at))? };
    next_names(leaves, at, inner).into_iter().find_map(|(at, rest)| condition(leaves, list, &at, rest))
}

fn picks(leaves: &[Leaf], at: &[String], text: &str) -> Option<Vec<Pick>> {
    next_names(leaves, at, text).into_iter().find_map(|(at, mut rest)| {
        let mut conditions = Vec::new();
        while let Some(inside) = rest.strip_prefix('[').filter(|_| is_list(leaves, &at)) {
            let (condition, onward) = condition(leaves, &at, &at, inside)?;
            conditions.push(condition);
            rest = onward;
        }
        let one_item = !conditions.is_empty() || !is_list(leaves, &at);
        let onward = if rest.is_empty() { Vec::new() } else { picks(leaves, &at, rest.strip_prefix('.').filter(|_| one_item)?)? };
        let chosen = (!conditions.is_empty()).then_some(Pick::Where(conditions));
        Some([Pick::In(at.last()?.clone())].into_iter().chain(chosen).chain(onward).collect())
    })
}

fn found<'j>(at: &'j Json, picks: &[Pick]) -> Option<&'j Json> {
    picks.iter().try_fold(at, |at, pick| match pick {
        Pick::In(name) => at.get(name),
        Pick::Where(conditions) => at.as_array()?.iter().find(|item| conditions.iter().all(|condition| condition.holds(item))),
    })
}

fn columns_of(picks: &[Pick]) -> Vec<Vec<String>> {
    let mut at = Vec::new();
    let mut out = Vec::new();
    for pick in picks {
        match pick {
            Pick::In(name) => at.push(name.clone()),
            Pick::Where(conditions) => out.extend(conditions.iter().map(|c| [at.as_slice(), &c.path].concat())),
        }
    }
    out.push(at);
    out
}

struct Wanted {
    name: String,
    picks: Vec<Pick>,
    leaves: BTreeSet<usize>,
}

fn properties(wanted: &[Wanted], record: &Json) -> Map<String, Json> {
    wanted.iter().map(|w| (w.name.clone(), found(record, &w.picks).cloned().unwrap_or(Json::Null))).collect()
}

fn told_day(days: i64) -> Json {
    chrono::DateTime::from_timestamp(days * 86_400, 0).map_or(Json::Null, |d| json!(d.format("%Y-%m-%d").to_string()))
}

fn told_moment(at: Option<chrono::DateTime<chrono::Utc>>, in_utc: bool) -> Json {
    at.map_or(Json::Null, |at| json!(at.format(if in_utc { "%Y-%m-%dT%H:%M:%S%.fZ" } else { "%Y-%m-%dT%H:%M:%S%.f" }).to_string()))
}

fn told_clock(nanoseconds: Option<i64>) -> Json {
    let clock = nanoseconds.and_then(|n| chrono::NaiveTime::from_num_seconds_from_midnight_opt(u32::try_from(n.div_euclid(1_000_000_000)).ok()?, n.rem_euclid(1_000_000_000) as u32));
    clock.map_or(Json::Null, |clock| json!(clock.format("%H:%M:%S%.f").to_string()))
}

fn since_1970(n: i64, unit: &TimeUnit) -> Option<chrono::DateTime<chrono::Utc>> {
    match unit {
        TimeUnit::MILLIS => chrono::DateTime::from_timestamp_millis(n),
        TimeUnit::MICROS => chrono::DateTime::from_timestamp_micros(n),
        TimeUnit::NANOS => Some(chrono::DateTime::from_timestamp_nanos(n)),
    }
}

fn since_midnight(n: i64, unit: &TimeUnit) -> Option<i64> {
    n.checked_mul(match unit {
        TimeUnit::MILLIS => 1_000_000,
        TimeUnit::MICROS => 1000,
        TimeUnit::NANOS => 1,
    })
}

fn scale_of(column: &ColumnDescriptor) -> Option<i32> {
    match column.logical_type_ref() {
        Some(LogicalType::Decimal(decimal)) => Some(decimal.scale),
        _ => (column.converted_type() == ConvertedType::DECIMAL).then(|| column.type_scale()),
    }
}

fn told_exactly(whole: &BigInt) -> Json {
    i64::try_from(whole).map(Json::from).or_else(|_| u64::try_from(whole).map(Json::from)).unwrap_or_else(|_| json!(whole.to_string()))
}

fn told_decimal(unscaled: &BigInt, scale: i32) -> Json {
    let ten = BigInt::from(10);
    if scale <= 0 {
        return told_exactly(&(unscaled * ten.pow(scale.unsigned_abs())));
    }
    let one = ten.pow(scale.unsigned_abs());
    let whole = unscaled / &one;
    if whole.magnitude() > BigInt::from(FLOAT_IS_EXACT_TO).magnitude() && &whole * &one == *unscaled {
        return told_exactly(&whole);
    }
    format!("{unscaled}e-{scale}").parse::<f64>().map_or(Json::Null, |n| json!(n))
}

fn told_whole(n: i64, column: &ColumnDescriptor) -> Json {
    if let Some(scale) = scale_of(column) {
        return told_decimal(&n.into(), scale);
    }
    match (column.logical_type_ref(), column.converted_type()) {
        (Some(LogicalType::Date), _) | (None, ConvertedType::DATE) => told_day(n),
        (Some(LogicalType::Timestamp(at)), _) => told_moment(since_1970(n, &at.unit), at.is_adjusted_to_u_t_c),
        (None, ConvertedType::TIMESTAMP_MILLIS) => told_moment(since_1970(n, &TimeUnit::MILLIS), true),
        (None, ConvertedType::TIMESTAMP_MICROS) => told_moment(since_1970(n, &TimeUnit::MICROS), true),
        (Some(LogicalType::Time(at)), _) => told_clock(since_midnight(n, &at.unit)),
        (None, ConvertedType::TIME_MILLIS) => told_clock(since_midnight(n, &TimeUnit::MILLIS)),
        (None, ConvertedType::TIME_MICROS) => told_clock(since_midnight(n, &TimeUnit::MICROS)),
        (Some(LogicalType::Integer(whole)), _) if !whole.is_signed => if whole.bit_width == 64 { json!(n as u64) } else { json!(n as u32) },
        (None, ConvertedType::UINT_64) => json!(n as u64),
        (None, ConvertedType::UINT_8 | ConvertedType::UINT_16 | ConvertedType::UINT_32) => json!(n as u32),
        _ => json!(n),
    }
}

fn told_bytes(bytes: &[u8], column: &ColumnDescriptor) -> Json {
    if let Some(scale) = scale_of(column) {
        return told_decimal(&BigInt::from_signed_bytes_be(bytes), scale);
    }
    if let (Some(LogicalType::Float16), [low, high]) = (column.logical_type_ref(), bytes) {
        return json!(half::f16::from_le_bytes([*low, *high]).to_f64());
    }
    if let (Some(LogicalType::Uuid), Ok(id)) = (column.logical_type_ref(), uuid::Uuid::from_slice(bytes)) {
        return json!(id.to_string());
    }
    std::str::from_utf8(bytes).map_or(Json::Null, |text| json!(text))
}

fn is_number(column: &ColumnDescriptor) -> bool {
    match column.physical_type() {
        Physical::FLOAT | Physical::DOUBLE => true,
        Physical::INT32 | Physical::INT64 => told_whole(0, column).is_number(),
        _ => scale_of(column).is_some() || matches!(column.logical_type_ref(), Some(LogicalType::Float16)),
    }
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

#[derive(Clone, Copy)]
enum As {
    Value,
    Shape,
    Bounds,
}

fn cells(chunks: &Arc<Chunks>, meta: &ParquetMetaData, group: usize, column: usize, rows: &[usize], told: As) -> Read<Vec<Cell>> {
    let of = meta.row_group(group);
    let chunk = of.column(column);
    let descriptor = chunk.column_descr_ptr();
    let pages = SerializedPageReader::new(chunks.clone(), chunk, of.num_rows() as usize, None)?;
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
                    let (records, _, levels) = reader.read_records(left.min(ROWS_AT_ONCE), Some(&mut defined), Some(&mut repeated), &mut values)?;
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
    let bytes = |bytes: &[u8]| match told {
        As::Value => told_bytes(bytes, &descriptor),
        As::Shape => file::package_shape(bytes).unwrap_or(Json::Null),
        As::Bounds => json!(file::package_shape(bytes).ok().and_then(|shape| file::bounds(&shape))),
    };
    match get_column_reader(descriptor.clone(), Box::new(pages)) {
        ColumnReader::BoolColumnReader(r) => read_with!(r, |v| json!(v)),
        ColumnReader::Int32ColumnReader(r) => read_with!(r, |v| told_whole(i64::from(*v), &descriptor)),
        ColumnReader::Int64ColumnReader(r) => read_with!(r, |v| told_whole(*v, &descriptor)),
        ColumnReader::Int96ColumnReader(r) => read_with!(r, |v| told_moment(Some(chrono::DateTime::from_timestamp_nanos(v.to_nanos())), false)),
        ColumnReader::FloatColumnReader(r) => read_with!(r, |v| v.to_string().parse::<f64>().map_or(Json::Null, |v| json!(v))),
        ColumnReader::DoubleColumnReader(r) => read_with!(r, |v| json!(v)),
        ColumnReader::ByteArrayColumnReader(r) => read_with!(r, |v| bytes(v.data())),
        ColumnReader::FixedLenByteArrayColumnReader(r) => read_with!(r, |v| bytes(v.data())),
    }
    Ok(out)
}

fn pages_with(chunks: &Arc<Chunks>, meta: &ParquetMetaData, group: usize, column: usize, rows: &[usize]) -> Read<Vec<Span>> {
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
    let mut reader = SerializedPageReader::new(chunks.clone(), chunk, of.num_rows() as usize, None)?;
    let flat = chunk.column_descr().max_rep_level() == 0;
    let mut pages: Vec<(u64, bool)> = Vec::new();
    let mut row = 0;
    while let Some(page) = reader.peek_next_page()? {
        let at = chunks.header_at.lock().unwrap().as_ref().map_or(start, |seen| seen.start);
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

#[derive(Default)]
struct Rows {
    near: Vec<usize>,
    nowhere: Vec<usize>,
}

struct Opened<'a> {
    remote: Remote<'a>,
    chunks: Arc<Chunks>,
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
        let sides = [["xmin", "min_x"], ["ymin", "min_y"], ["xmax", "max_x"], ["ymax", "max_y"]];
        let said = |side: &str| {
            let path: Vec<&str> = geometry["covering"]["bbox"][side].as_array()?.iter().filter_map(Json::as_str).collect();
            at(&path.join("."))
        };
        let extent = server.form.catalogue.as_ref().and_then(|c| c.extent.as_ref());
        let by_form = |spellings: &[&str]| spellings.iter().find_map(|side| at(&format!("{}.{side}", extent?)));
        let around: Option<Vec<usize>> = sides.iter().map(|spellings| said(spellings[0]).or_else(|| by_form(spellings))).collect();
        let crs = server.form.crs.clone().or_else(|| crs_said(geometry))
            .ok_or_else(|| wrong(tr("het bestand noemt geen stelsel met een code; zet crs in het formulier", "the file names no CRS with a code; set crs in the form")))?;
        Ok(Opened { around: around.and_then(|a| a.try_into().ok()), shape, crs, meta: Arc::new(meta), leaves, chunks: Arc::new(Chunks { pieces: remote.pieces.clone(), wanted: Mutex::default(), header_at: Mutex::default() }), remote })
    }

    fn with<T>(&self, work: impl Fn(&Arc<Chunks>) -> Read<T>) -> Result<T, Fault> {
        loop {
            self.chunks.header_at.lock().unwrap().take();
            let error = match work(&self.chunks) {
                Ok(found) => return Ok(found),
                Err(error) => error,
            };
            let wanted = self.chunks.wanted.lock().unwrap().take();
            let cut_off = || {
                let seen = self.chunks.header_at.lock().unwrap().clone()?;
                let length = seen.end - seen.start;
                let longer = seen.start..(seen.start + (length * 16).max(HEADER)).min(self.remote.pieces.size);
                (length < LONGEST_HEADER && longer.end > seen.end).then_some(longer)
            };
            match wanted.or_else(cut_off) {
                Some(span) => self.remote.get(&[span])?,
                None => return Err(Fault::Failed(format!("{} · Parquet: {error}", self.remote.file.url))),
            }
        }
    }

    fn chunk(&self, group: usize, column: usize) -> Span {
        let (start, length) = self.meta.row_group(group).column(column).byte_range();
        start..start + length
    }

    fn groups_near(&self, bbox: [f64; 4]) -> Vec<usize> {
        let near = |group: &usize| {
            let Some(around) = self.around else { return true };
            let of = self.meta.row_group(*group);
            let side = |i: usize| of.column(around[i]).statistics().filter(|s| s.null_count_opt() == Some(0)).and_then(ends);
            match (side(0), side(1), side(2), side(3)) {
                (Some((w, _)), Some((s, _)), Some((_, e)), Some((_, n))) => meets([w, s, e, n], bbox),
                _ => true,
            }
        };
        (0..self.meta.num_row_groups()).filter(near).collect()
    }

    fn shapes_that_tell_where(&self) -> Vec<Span> {
        let groups = if self.around.is_some() { 0 } else { self.meta.num_row_groups() };
        (0..groups).map(|group| self.chunk(group, self.shape)).collect()
    }

    fn values(&self, group: usize, column: usize, rows: &[usize]) -> Result<Vec<Cell>, Fault> {
        self.with(|chunks| cells(chunks, &self.meta, group, column, rows, if column == self.shape { As::Shape } else { As::Value }))
    }

    fn rows_near(&self, group: usize, bbox: [f64; 4]) -> Result<Rows, Fault> {
        let all: Vec<usize> = (0..self.meta.row_group(group).num_rows() as usize).collect();
        let Some(around) = self.around else { return self.rows_with_a_shape_near(group, &all, bbox) };
        let mut sides: Vec<Vec<f64>> = Vec::new();
        for column in around {
            sides.push(self.values(group, column, &all)?.into_iter().map(|c| c.value.as_f64().unwrap_or(f64::NAN)).collect());
        }
        let mut near = Vec::new();
        let mut missing = Vec::new();
        for row in all {
            let bounds = [sides[0][row], sides[1][row], sides[2][row], sides[3][row]];
            if !bounds.iter().all(|side| side.is_finite()) {
                missing.push(row);
            } else if meets(bounds, bbox) {
                near.push(row);
            }
        }
        if missing.is_empty() {
            return Ok(Rows { near, nowhere: Vec::new() });
        }
        let rows = self.rows_with_a_shape_near(group, &missing, bbox)?;
        near.extend(rows.near);
        near.sort_unstable();
        Ok(Rows { near, nowhere: rows.nowhere })
    }

    fn rows_with_a_shape_near(&self, group: usize, all: &[usize], bbox: [f64; 4]) -> Result<Rows, Fault> {
        if self.around.is_none() {
            self.remote.get(&[self.chunk(group, self.shape)])?;
        }
        let mut rows = Rows::default();
        for cell in self.with(|chunks| cells(chunks, &self.meta, group, self.shape, all, As::Bounds))? {
            match serde_json::from_value::<[f64; 4]>(cell.value) {
                Ok(bounds) if meets(bounds, bbox) => rows.near.push(all[cell.row]),
                Ok(_) => {}
                Err(_) => rows.nowhere.push(all[cell.row]),
            }
        }
        Ok(rows)
    }

    fn wanted(&self, name: &str) -> Option<Wanted> {
        let picks = picks(&self.leaves, &[], name)?;
        let columns = columns_of(&picks);
        let leaves = (0..self.leaves.len()).filter(|i| columns.iter().any(|column| self.leaves[*i].path.starts_with(column))).collect();
        Some(Wanted { name: name.to_owned(), picks, leaves })
    }

    fn without(&self, field: &str) -> Fault {
        Fault::Failed(format!("{} · {field} · {}", self.remote.file.url, tr("het filter vraagt een kolom die dit bestand niet heeft; een veld in een lijst staat er als lijst[veld=waarde].veld", "the filter asks for a column this file does not have; a field inside a list is written as list[field=value].field")))
    }

    fn plain_fields(&self) -> Vec<Wanted> {
        let mut paths: Vec<Vec<String>> = Vec::new();
        for (i, leaf) in self.leaves.iter().enumerate() {
            let path = leaf.path_to_list();
            if i != self.shape && !self.around.is_some_and(|a| a.contains(&i)) && !paths.contains(&path) {
                paths.push(path);
            }
        }
        let reads = |path: &Vec<String>| self.wanted(&path.join(".")).filter(|wanted| columns_of(&wanted.picks) == [path.clone()]);
        paths.iter().filter_map(reads).collect()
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
        let kept = file::folder_of(server, url).join("parts");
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
        let folder = kept.join(file::short(&start));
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
        let kept = self.folder.join(format!("{}.json", file::short(url)));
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
        if self.server.caller().reads_from_disk(url) {
            return Ok((vec![url.to_owned()], None));
        }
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

struct Near {
    chosen: Vec<Chosen>,
    nowhere: Vec<Chosen>,
    searched_all: bool,
}

struct Extract<'a> {
    server: &'a Server<'a>,
    files: Vec<Opened<'a>>,
    fields: Option<BTreeSet<String>>,
    crs: String,
    release: Option<String>,
    updated: Option<String>,
    dropped: RefCell<BTreeMap<String, [usize; 2]>>,
    seen: BTreeSet<(usize, usize, usize)>,
    nowhere: file::Nowhere,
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
            None => file.plain_fields(),
        }
    }

    fn near(&self, bbox: [f64; 4], room: u64) -> Result<Near, Fault> {
        let filters = self.server.filters();
        let mut chosen = Vec::new();
        let mut nowhere = Vec::new();
        let mut count = 0;
        for (at, file) in self.files.iter().enumerate() {
            let groups = file.groups_near(bbox);
            let asked_of_the_file = filters.iter().filter(|f| !f.field.starts_with('@'));
            let tested = asked_of_the_file.map(|f| Ok((*f, file.wanted(&f.field).ok_or_else(|| file.without(&f.field))?))).collect::<Result<Vec<(&Filter, Wanted)>, Fault>>()?;
            let columns: BTreeSet<usize> = tested.iter().flat_map(|(_, w)| w.leaves.iter().copied()).collect();
            let sides: Vec<Span> = groups.iter().flat_map(|g| file.around.into_iter().flatten().map(|c| file.chunk(*g, c))).collect();
            file.remote.get(&sides)?;
            self.server.will_fetch(total(&file.remote.missing(&file.shapes_that_tell_where())))?;
            for group in groups {
                if self.server.cancelled() {
                    return Err(Fault::Cancelled);
                }
                if file.around.is_none() {
                    if count > room {
                        return Ok(Near { chosen, nowhere, searched_all: false });
                    }
                    self.server.tell(format!("{} · {}/{}", tr("Dit bestand zegt niet per object waar het ligt; de vormen worden gelezen om te zien wat in het gebied ligt", "This file does not say per object where it lies; its shapes are read to see what lies in the area"), group + 1, file.meta.num_row_groups()));
                }
                let Rows { near: mut rows, nowhere: missing } = file.rows_near(group, bbox)?;
                if !missing.is_empty() {
                    nowhere.push(Chosen { file: at, group, rows: missing });
                }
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
                    count += rows.len() as u64;
                    chosen.push(Chosen { file: at, group, rows });
                }
                file.remote.pieces.make_room();
            }
        }
        Ok(Near { chosen, nowhere, searched_all: true })
    }

    fn spans(&self, file: &Opened, group: usize, rows: &[usize], columns: &BTreeSet<usize>) -> Result<Vec<Span>, Fault> {
        let mut out = Vec::new();
        for column in columns {
            out.extend(file.with(|chunks| pages_with(chunks, &file.meta, group, *column, rows))?);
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

    fn told_only_by_fetching(&self) -> Option<Counted> {
        let (mut whole, mut coming) = (0, 0);
        for file in &self.files {
            let shapes = file.shapes_that_tell_where();
            whole += total(&shapes);
            coming += shapes.iter().map(|shape| total(&file.remote.missing(std::slice::from_ref(shape)))).sum::<u64>();
        }
        (coming > 0).then_some(Counted { objects: None, bytes: Some(whole), coming: Some(coming), ..Counted::default() })
    }

    fn counted(&self, bbox: [f64; 4]) -> Result<Counted, Fault> {
        let Near { chosen, .. } = self.near(bbox, u64::MAX)?;
        let (_, whole, coming) = self.needed(&chosen)?;
        Ok(Counted { objects: Some(chosen.iter().map(|c| c.rows.len() as u64).sum()), bytes: Some(whole), coming: Some(coming), ..Counted::default() })
    }

    fn features(&mut self, bbox: [f64; 4], room: u64) -> Result<Part, Fault> {
        let Near { mut chosen, nowhere, searched_all } = self.near(bbox, room)?;
        for part in nowhere {
            if self.server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let file = &self.files[part.file];
            let meaning = self.server.form.meaning(&self.server.layer.name);
            let wanted: Vec<_> = meaning.into_iter().flat_map(|m| &m.identifier).filter_map(|field| file.wanted(field)).collect();
            let columns = wanted.iter().flat_map(|w| w.leaves.iter().copied()).collect();
            let spans = self.spans(file, part.group, &part.rows, &columns)?;
            self.server.will_fetch(total(&file.remote.missing(&spans)))?;
            file.remote.get(&spans)?;
            let records = file.records(part.group, &part.rows, &columns)?;
            for (row, record) in part.rows.into_iter().zip(records) {
                if self.seen.insert((part.file, part.group, row)) {
                    self.nowhere.see(self.server, &json!({"properties": properties(&wanted, &record)}), None);
                }
            }
            file.remote.pieces.make_room();
        }
        let count: u64 = chosen.iter().map(|c| c.rows.len() as u64).sum();
        let matched = searched_all.then_some(count);
        let mut left = usize::try_from(room).unwrap_or(usize::MAX);
        for part in &mut chosen {
            part.rows.truncate(left);
            left -= part.rows.len();
        }
        let (spans, whole, coming) = self.needed(&chosen)?;
        self.server.will_fetch(coming)?;
        self.server.tell(Counted { objects: matched, bytes: Some(whole), coming: Some(coming), ..Counted::default() }.says());
        for (file, spans) in self.files.iter().zip(&spans) {
            file.remote.get(spans)?;
        }
        let mut features = Vec::new();
        let mut unplaced = 0;
        for part in &chosen {
            if self.server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let file = &self.files[part.file];
            let wanted = self.wanted(file);
            let records = file.records(part.group, &part.rows, &wanted.iter().flat_map(|w| w.leaves.iter().copied()).collect())?;
            let shapes = file.values(part.group, file.shape, &part.rows)?;
            for ((row, record), shape) in part.rows.iter().zip(&records).zip(shapes) {
                let feature = json!({"type": "Feature", "geometry": shape.value, "properties": properties(&wanted, record)});
                if shape.value.is_null() {
                    unplaced += 1;
                    if self.seen.insert((part.file, part.group, *row)) {
                        self.nowhere.see(self.server, &feature, None);
                    }
                } else {
                    features.push(feature);
                }
            }
            file.remote.pieces.make_room();
        }
        let end = if count > room { End::Capped } else { End::All };
        Ok(Part { features, matched: matched.map(|n| n - unplaced), end })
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
    Ok(Extract { server, files, fields: fields_of(server.form, &server.layer.name), crs, release, updated, dropped: RefCell::default(), seen: BTreeSet::new(), nowhere: file::Nowhere::default() })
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
        let words = |wanted: &Wanted| match wanted.picks.first() {
            Some(Pick::In(column)) => said.get(column).cloned(),
            _ => None,
        };
        let inside = |wanted: &Wanted| {
            let names: Vec<&str> = wanted.leaves.iter().map(|i| file.leaves[*i].name.as_str()).collect();
            (names.len() > 1).then(|| names.join(", "))
        };
        let numeric = |leaf: &usize| is_number(&file.meta.file_metadata().schema_descr().column(*leaf));
        let one = |wanted: &Wanted| wanted.leaves.last().filter(|_| wanted.leaves.len() == 1).copied();
        let plain = file.plain_fields().into_iter().map(|wanted| Field {
            description: words(&wanted).into_iter().chain(inside(&wanted)).reduce(|a, b| format!("{a}\n{b}")),
            number: one(&wanted).is_some_and(|leaf| numeric(&leaf) && !file.leaves[leaf].steps.iter().any(|s| matches!(s, Step::Each(_)))),
            name: wanted.name,
            ..Field::default()
        });
        let named = fields_of(server.form, &server.layer.name).unwrap_or_default();
        let picked = named.iter().filter_map(|name| file.wanted(name)).filter(|wanted| wanted.picks.iter().any(|p| matches!(p, Pick::Where(_)))).map(|wanted| Field {
            description: words(&wanted),
            number: one(&wanted).is_some_and(|leaf| numeric(&leaf)),
            name: wanted.name,
            ..Field::default()
        });
        Ok(Offered {
            city: None,
            objects_in: None,
            sheet: None,
            pixels: None,
            cell: None,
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
            if let Some(unknown) = extract.told_only_by_fetching() {
                return Ok(unknown);
            }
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
        notes.extend(self.nowhere.note());
        notes
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }
}
