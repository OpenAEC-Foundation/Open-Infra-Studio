use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use encoding_rs::Encoding;
use serde_json::{Map, Value};
use shapefile::dbase::{encoding::EncodingRs, FieldValue, ReaderBuilder, Record};

use crate::lang::tr;

const HEADER: usize = 32;
const TYPE_IN_COLUMN: usize = 11;
const DECIMALS_IN_COLUMN: usize = 17;
const LARGEST_EXACT_WHOLE: f64 = 9_007_199_254_740_992.0;
const END_OF_COLUMNS: u8 = b'\r';
const ANSI_OF_AN_UNNAMED_COMPUTER: u8 = 0x57;
const LONGEST_LABEL: usize = 64;
const TEXTS_TO_JUDGE_BY: usize = 1000;
const LONGEST_CHARACTER: usize = 4;

pub(crate) type Reader = shapefile::Reader<BufReader<File>, NumbersInFull>;

pub(crate) struct NumbersInFull {
    file: BufReader<File>,
    at: u64,
    read_as: Vec<(u64, u8)>,
}

pub(crate) struct Text {
    page: CodePage,
    whole_numbers: HashSet<String>,
    pub(crate) assumed: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum CodePage {
    Web(&'static Encoding),
    Dos(u16),
}

struct Claim {
    named: String,
    page: Option<CodePage>,
}

struct Sample {
    bytes: Vec<u8>,
    fills_its_field: bool,
}

#[derive(Default)]
struct Fit {
    readable: usize,
    garbled: usize,
}

pub(crate) fn open(path: &Path) -> Result<Reader, shapefile::Error> {
    let shapes = shapefile::ShapeReader::from_path(path)?;
    let table = path.with_extension("dbf");
    if !table.exists() {
        return Err(shapefile::Error::MissingDbf);
    }
    let (table, has_memo) = NumbersInFull::of(File::open(&table)?);
    let builder = ReaderBuilder::new().with_encoding(EncodingRs::from(encoding_rs::X_USER_DEFINED));
    let memo = ["dbt", "fpt"].iter().filter(|_| has_memo).find_map(|ending| File::open(path.with_extension(ending)).ok());
    let records = match memo {
        Some(memo) => builder.build_with_memo(table, NumbersInFull { file: BufReader::new(memo), at: 0, read_as: Vec::new() })?,
        None => builder.build(table)?,
    };
    Ok(shapefile::Reader::new(shapes, records))
}

impl NumbersInFull {
    fn of(mut table: File) -> (NumbersInFull, bool) {
        let columns = columns(&mut table).map(|(columns, _)| columns).unwrap_or_default();
        let read_as = columns.iter().enumerate().filter_map(|(nth, column)| {
            let read_as = if holds_whole_numbers(column) { b'C' } else if column[TYPE_IN_COLUMN] == b'F' { b'N' } else { return None };
            Some((((nth + 1) * HEADER + TYPE_IN_COLUMN) as u64, read_as))
        }).collect();
        let has_memo = columns.iter().any(|column| column[TYPE_IN_COLUMN] == b'M');
        (NumbersInFull { file: BufReader::new(table), at: 0, read_as }, has_memo)
    }
}

impl Read for NumbersInFull {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let read = self.file.read(into)?;
        let end = self.at + read as u64;
        for (place, read_as) in self.read_as.iter().filter(|(place, _)| (self.at..end).contains(place)) {
            into[(place - self.at) as usize] = *read_as;
        }
        self.at = end;
        Ok(read)
    }
}

impl Seek for NumbersInFull {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.at = self.file.seek(to)?;
        Ok(self.at)
    }
}

impl Text {
    pub(crate) fn of(shapefile: &Path) -> Text {
        let mut table = File::open(shapefile.with_extension("dbf")).ok();
        let claims: Vec<Claim> = claim_beside(shapefile).into_iter().chain(table.as_mut().and_then(claim_inside)).collect();
        let samples = table.as_mut().and_then(|t| accented(t).ok()).unwrap_or_default();
        let unicode = CodePage::Web(encoding_rs::UTF_8);
        let as_unicode = unicode.fit(&samples);
        let wholly_unicode = as_unicode.readable > 0 && as_unicode.garbled == 0;
        let fits = |page: &CodePage| {
            let fit = page.fit(&samples);
            fit.garbled <= fit.readable && (page.joins_bytes() || !wholly_unicode)
        };
        let page = claims.iter().filter_map(|c| c.page).find(fits)
            .or_else(|| (as_unicode.readable > 0 && fits(&unicode)).then_some(unicode))
            .unwrap_or(CodePage::Web(encoding_rs::WINDOWS_1252));
        let assumed = match claims.first() {
            _ if samples.is_empty() => None,
            Some(claim) if claim.page == Some(page) => None,
            Some(claim) => Some(format!("{} {}{} {}.", tr("Het bestand noemt codepagina", "The file names code page"), claim.named,
                tr(", maar daar staat de tekst niet in; gelezen als", ", but its text is not in that; read as"), page.name())),
            None if page == unicode => None,
            None => Some(format!("{} {}.", tr("Het bestand zegt niet in welke codepagina de tekst staat; gelezen als", "The file does not say which code page its text is in; read as"), page.name())),
        };
        let whole_numbers = table.as_mut().and_then(|t| columns(t).ok()).into_iter().flat_map(|(columns, _)| columns)
            .filter(holds_whole_numbers).map(|column| page.decode(name_of(&column))).collect();
        Text { page, whole_numbers, assumed }
    }

    pub(crate) fn properties(&self, record: Record) -> Map<String, Value> {
        record.into_iter().map(|(name, value)| {
            let name = self.read(&name);
            let value = match &value {
                FieldValue::Character(digits) if self.whole_numbers.contains(&name) => digits.as_deref().map_or(Value::Null, whole_number),
                value => self.value(value),
            };
            (name, value)
        }).collect()
    }

    fn value(&self, value: &FieldValue) -> Value {
        match value {
            FieldValue::Character(Some(s)) | FieldValue::Memo(s) => Value::String(self.read(s).trim().to_string()),
            FieldValue::Numeric(Some(n)) | FieldValue::Double(n) | FieldValue::Currency(n) => serde_json::Number::from_f64(*n).map(Value::Number).unwrap_or(Value::Null),
            FieldValue::Integer(i) => Value::from(*i),
            FieldValue::Logical(Some(b)) => Value::Bool(*b),
            FieldValue::Date(Some(d)) => Value::String(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())),
            _ => Value::Null,
        }
    }

    fn read(&self, user_defined: &str) -> String {
        if user_defined.is_ascii() {
            return user_defined.to_owned();
        }
        match user_defined.chars().map(byte_behind).collect::<Option<Vec<u8>>>() {
            Some(bytes) => self.page.decode(&bytes),
            None => user_defined.to_owned(),
        }
    }
}

fn holds_whole_numbers(column: &[u8; HEADER]) -> bool {
    matches!(column[TYPE_IN_COLUMN], b'N' | b'F') && column[DECIMALS_IN_COLUMN] == 0
}

fn name_of(column: &[u8; HEADER]) -> &[u8] {
    column[..TYPE_IN_COLUMN].split(|b| *b == 0).next().unwrap_or_default()
}

fn whole_number(digits: &str) -> Value {
    let digits = digits.trim();
    match (digits.parse::<i64>(), digits.parse::<f64>()) {
        (Ok(whole), _) => Value::from(whole),
        (_, Ok(n)) if n.fract() == 0.0 && n.abs() <= LARGEST_EXACT_WHOLE => Value::from(n as i64),
        (_, Ok(n)) => serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number),
        _ => Value::Null,
    }
}

fn byte_behind(user_defined: char) -> Option<u8> {
    match u32::from(user_defined) {
        ascii @ 0..=0x7F => Some(ascii as u8),
        high @ 0xF780..=0xF7FF => Some((high & 0xFF) as u8),
        _ => None,
    }
}

impl CodePage {
    fn numbered(number: u16) -> Option<CodePage> {
        let web = match number {
            65001 => Some(encoding_rs::UTF_8),
            932 => Some(encoding_rs::SHIFT_JIS),
            936 => Some(encoding_rs::GBK),
            949 => Some(encoding_rs::EUC_KR),
            950 => Some(encoding_rs::BIG5),
            874 | 1250..=1258 => Encoding::for_label(format!("windows-{number}").as_bytes()),
            28591..=28605 => Encoding::for_label(format!("iso-8859-{}", number - 28590).as_bytes()),
            _ => None,
        };
        web.map(CodePage::Web).or_else(|| dos(number).map(|_| CodePage::Dos(number)))
    }

    fn labelled(label: &str) -> Option<CodePage> {
        if let Some(web) = Encoding::for_label(label.as_bytes()).filter(|e| e.is_ascii_compatible()) {
            return Some(CodePage::Web(web));
        }
        let digits: String = label.chars().filter(char::is_ascii_digit).collect();
        match digits.strip_prefix("8859") {
            Some(part) => Encoding::for_label(format!("iso-8859-{part}").as_bytes()).map(CodePage::Web),
            None => digits.parse().ok().and_then(CodePage::numbered),
        }
    }

    fn of_language_byte(byte: u8) -> Option<CodePage> {
        CodePage::numbered(match byte {
            0x01 | 0x09 | 0x0B | 0x0D | 0x0F | 0x11 | 0x15 | 0x18 | 0x19 | 0x1B => 437,
            0x02 | 0x0A | 0x0E | 0x10 | 0x12 | 0x14 | 0x16 | 0x1A | 0x1D | 0x25 | 0x37 => 850,
            0x03 | 0x58 | 0x59 => 1252,
            0x08 | 0x17 | 0x66 => 865,
            0x13 | 0x7B => 932,
            0x1C | 0x6C => 863,
            0x1F | 0x22 | 0x23 | 0x40 | 0x64 | 0x87 => 852,
            0x24 => 860,
            0x26 | 0x65 => 866,
            0x4D | 0x7A => 936,
            0x4E | 0x79 => 949,
            0x4F | 0x78 => 950,
            0x50 | 0x7C => 874,
            0x67 => 861,
            0x6A | 0x86 => 737,
            0x6B | 0x88 => 857,
            0x7D => 1255,
            0x7E => 1256,
            0xC8 => 1250,
            0xC9 => 1251,
            0xCA => 1254,
            0xCB => 1253,
            0xCC => 1257,
            0xF0 => 65001,
            _ => return None,
        })
    }

    fn name(self) -> String {
        match self {
            CodePage::Web(encoding) => encoding.name().to_owned(),
            CodePage::Dos(number) => format!("CP{number}"),
        }
    }

    fn joins_bytes(self) -> bool {
        matches!(self, CodePage::Web(encoding) if !encoding.is_single_byte())
    }

    fn decode(self, bytes: &[u8]) -> String {
        match self {
            CodePage::Web(encoding) => {
                let text = encoding.decode_without_bom_handling(bytes).0;
                if self.joins_bytes() { text.trim_end_matches('\u{fffd}').to_owned() } else { text.into_owned() }
            }
            CodePage::Dos(number) => dos(number).map_or_else(|| String::from_utf8_lossy(bytes).into_owned(), |table| table.decode_string_lossy(bytes)),
        }
    }

    fn fit(self, samples: &[Sample]) -> Fit {
        let CodePage::Web(encoding) = self else { return Fit { readable: samples.len(), garbled: 0 } };
        let reads = |bytes: &[u8]| encoding.decode_without_bom_handling_and_without_replacement(bytes).is_some();
        let mut fit = Fit::default();
        for Sample { bytes, fills_its_field } in samples {
            let cut_at_the_end = || *fills_its_field && (1..LONGEST_CHARACTER.min(bytes.len())).any(|n| reads(&bytes[..bytes.len() - n]));
            if reads(bytes) {
                fit.readable += 1;
            } else if !cut_at_the_end() {
                fit.garbled += 1;
            }
        }
        fit
    }
}

fn dos(number: u16) -> Option<&'static oem_cp::code_table_type::TableType> {
    oem_cp::code_table::DECODING_TABLE_CP_MAP.get(&number)
}

fn claim_beside(shapefile: &Path) -> Option<Claim> {
    let mut start = Vec::new();
    ["cpg", "CPG"].iter().find_map(|ending| File::open(shapefile.with_extension(ending)).ok())?.take(4 * LONGEST_LABEL as u64).read_to_end(&mut start).ok()?;
    let text = String::from_utf8_lossy(&start);
    let label = text.trim_start_matches('\u{feff}').trim();
    if label.is_empty() {
        None
    } else if label.len() <= LONGEST_LABEL && !label.contains(char::is_control) {
        Some(Claim { named: label.to_owned(), page: CodePage::labelled(label) })
    } else {
        let start: String = label.chars().filter(|c| c.is_ascii_graphic()).take(LONGEST_LABEL / 4).collect();
        Some(Claim { named: format!("{start}…"), page: None })
    }
}

fn claim_inside(table: &mut File) -> Option<Claim> {
    let mut header = [0; HEADER];
    table.rewind().and_then(|_| table.read_exact(&mut header)).ok()?;
    match header[29] {
        0 | ANSI_OF_AN_UNNAMED_COMPUTER => None,
        byte => {
            let page = CodePage::of_language_byte(byte);
            Some(Claim { named: page.map_or_else(|| format!("0x{byte:02X}"), CodePage::name), page })
        }
    }
}

fn columns(table: &mut File) -> std::io::Result<(Vec<[u8; HEADER]>, u64)> {
    table.rewind()?;
    let mut header = [0; HEADER];
    let mut columns = Vec::new();
    table.read_exact(&mut header)?;
    let first_record = u16::from_le_bytes([header[8], header[9]]);
    for _ in 1..usize::from(first_record) / HEADER {
        let mut column = [0; HEADER];
        table.read_exact(&mut column)?;
        if column[0] == END_OF_COLUMNS {
            break;
        }
        columns.push(column);
    }
    table.rewind()?;
    Ok((columns, first_record.into()))
}

fn accented(table: &mut File) -> std::io::Result<Vec<Sample>> {
    let (described, first_record) = columns(table)?;
    let mut table = BufReader::new(table);
    let mut samples = Vec::new();
    let mut columns = Vec::new();
    let mut record_length = 1;
    for column in described {
        let width = usize::from(column[16]);
        if column[TYPE_IN_COLUMN] == b'C' {
            columns.push(record_length..record_length + width);
        }
        record_length += width;
        samples.extend(Sample::accented(name_of(&column), 10));
    }
    table.seek(SeekFrom::Start(first_record))?;
    let mut record = vec![0; record_length];
    while samples.len() < TEXTS_TO_JUDGE_BY && table.read_exact(&mut record).is_ok() {
        samples.extend(columns.iter().filter_map(|column| Sample::accented(&record[column.clone()], column.len())));
    }
    Ok(samples)
}

impl Sample {
    fn accented(field: &[u8], width: usize) -> Option<Sample> {
        let bytes = field.split(|b| *b == 0).next().unwrap_or_default().trim_ascii_end();
        (!bytes.is_ascii()).then(|| Sample { bytes: bytes.to_vec(), fills_its_field: bytes.len() >= width })
    }
}
