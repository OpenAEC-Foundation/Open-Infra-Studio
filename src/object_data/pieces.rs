use ocs_plugin_api::host::{codec::EntityType, ExtendedDataRecord, XDataValue};

use crate::lang::tr_format;

const LONGEST_STRING: usize = 255;
const ESCAPED_IN_AN_OLD_DWG: usize = 7;
const SHORTEST_FULL_PIECE: usize = 64;
pub(crate) const RECORD_BYTES: usize = i16::MAX as usize;
const OUR_RECORDS: &str = "OPENINFRA";

struct Piece<'a> {
    key: &'a str,
    at: usize,
    of: usize,
    text: &'a str,
}

impl<'a> Piece<'a> {
    fn read(string: &'a str) -> Option<Piece<'a>> {
        let (name, text) = string.split_once('=')?;
        let (key, place) = name.rsplit_once('#')?;
        let (at, of) = place.split_once('/')?;
        let number = |digits: &str| digits.parse::<usize>().ok().filter(|n| n.to_string() == digits);
        let (at, of) = (number(at)?, number(of)?);
        (of >= 2 && (1..=of).contains(&at)).then_some(Piece { key, at, of, text })
    }

    fn of_value(value: &'a XDataValue) -> Option<Piece<'a>> {
        match value {
            XDataValue::String(string) => Piece::read(string),
            _ => None,
        }
    }

    fn is_full_before(&self, next: &Piece) -> bool {
        next.text.chars().next().is_some_and(|c| width(self.text) + width_of(c) > room(self.key, self.of).unwrap_or(0))
    }
}

fn width_of(c: char) -> usize {
    if c.is_ascii() { 1 } else { ESCAPED_IN_AN_OLD_DWG * c.len_utf16() }
}

fn width(text: &str) -> usize {
    text.chars().map(width_of).sum()
}

fn room(key: &str, of: usize) -> Option<usize> {
    let marks = "#/=".len() + 2 * of.to_string().len();
    LONGEST_STRING.checked_sub(width(key) + marks).filter(|room| *room >= 2 * ESCAPED_IN_AN_OLD_DWG)
}

fn cut_to(room: usize, text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let (mut from, mut filled) = (0, 0);
    for (at, c) in text.char_indices() {
        if filled + width_of(c) > room {
            pieces.push(&text[from..at]);
            (from, filled) = (at, 0);
        }
        filled += width_of(c);
    }
    pieces.push(&text[from..]);
    pieces
}

fn split(string: &str) -> Option<Vec<String>> {
    let (key, text) = string.split_once('=')?;
    [9, 99, 999].into_iter().find_map(|most| {
        let pieces = cut_to(room(key, most)?, text);
        let of = pieces.len();
        (of.to_string().len() == most.to_string().len()).then(|| pieces.iter().enumerate().map(|(i, piece)| format!("{key}#{}/{of}={piece}", i + 1)).collect())
    })
}

fn is_long(value: &XDataValue) -> bool {
    matches!(value, XDataValue::String(string) if !can_stand_whole(string))
}

fn can_stand_whole(string: &str) -> bool {
    string.len() < LONGEST_STRING || string.len() == LONGEST_STRING && Piece::read(string).is_some()
}

fn split_record(record: &ExtendedDataRecord) -> Option<ExtendedDataRecord> {
    if !record.values.iter().any(is_long) {
        return None;
    }
    let long: Vec<&str> = record.values.iter().filter(|value| is_long(value)).filter_map(|value| match value {
        XDataValue::String(string) => string.split_once('=').map(|(key, _)| key),
        _ => None,
    }).collect();
    let mut out = ExtendedDataRecord::new(&record.application_name);
    for value in &record.values {
        match value {
            XDataValue::String(string) if is_long(value) => match split(string) {
                Some(pieces) => out.values.extend(pieces.into_iter().map(XDataValue::String)),
                None => out.add_value(value.clone()),
            },
            _ if Piece::of_value(value).is_some_and(|piece| long.contains(&piece.key)) => {}
            _ => out.add_value(value.clone()),
        }
    }
    Some(out)
}

fn whole_run<'a>(values: &'a [XDataValue], from: usize) -> Option<(usize, String)> {
    let first = match &values[from] {
        XDataValue::String(string) if string.len() >= SHORTEST_FULL_PIECE => Piece::read(string).filter(|piece| piece.at == 1)?,
        _ => return None,
    };
    let run: Vec<Piece<'a>> = values.get(from..from + first.of)?.iter().map_while(Piece::of_value).collect();
    let in_order = run.iter().enumerate().all(|(i, piece)| piece.key == first.key && piece.of == first.of && piece.at == i + 1);
    let full = run.windows(2).all(|pair| pair[0].is_full_before(&pair[1]));
    let named = |value: &&XDataValue| match value {
        XDataValue::String(string) => string.split_once('=').is_some_and(|(key, _)| key == first.key) || Piece::read(string).is_some_and(|piece| piece.key == first.key),
        _ => false,
    };
    (run.len() == first.of && in_order && full && values.iter().filter(named).count() == first.of)
        .then(|| (first.of, format!("{}={}", first.key, run.iter().map(|piece| piece.text).collect::<String>())))
}

fn joined_record(record: &ExtendedDataRecord) -> Option<ExtendedDataRecord> {
    let mut out: Option<ExtendedDataRecord> = None;
    let mut at = 0;
    while at < record.values.len() {
        let run = whole_run(&record.values, at);
        if run.is_some() && out.is_none() {
            out = Some(ExtendedDataRecord { application_name: record.application_name.clone(), values: record.values[..at].to_vec() });
        }
        let (read, value) = run.map_or_else(|| (1, None), |(read, whole)| (read, Some(XDataValue::String(whole))));
        if let Some(out) = &mut out {
            out.add_value(value.unwrap_or_else(|| record.values[at].clone()));
        }
        at += read;
    }
    out
}

fn change(e: &mut EntityType, changed: impl Fn(&ExtendedDataRecord) -> Option<ExtendedDataRecord>) {
    let data = &mut e.common_mut().extended_data;
    let new: Vec<ExtendedDataRecord> = data.records().iter().filter(|record| record.application_name.starts_with(OUR_RECORDS)).filter_map(changed).collect();
    for record in new {
        data.upsert_record(record);
    }
}

pub(crate) fn has_long_text(e: &EntityType) -> bool {
    e.common().extended_data.records().iter().any(|record| record.application_name.starts_with(OUR_RECORDS) && record.values.iter().any(is_long))
}

pub(crate) fn split_texts(e: &mut EntityType) {
    change(e, split_record);
}

pub(crate) fn join_texts(e: &mut EntityType) {
    change(e, joined_record);
}

pub(crate) fn join_texts_of(record: ExtendedDataRecord) -> ExtendedDataRecord {
    joined_record(&record).unwrap_or(record)
}

pub(crate) fn split_texts_of(record: ExtendedDataRecord) -> ExtendedDataRecord {
    split_record(&record).unwrap_or(record)
}

pub(crate) fn stored_bytes(record: &ExtendedDataRecord) -> usize {
    let strings = |record: &ExtendedDataRecord| record.values.iter().map(|value| match value {
        XDataValue::String(string) => 4 + 2 * string.encode_utf16().count(),
        _ => 25,
    }).sum();
    split_record(record).as_ref().map_or_else(|| strings(record), strings)
}

pub(crate) fn fits(e: &EntityType) -> Result<(), String> {
    let ours = |record: &&ExtendedDataRecord| record.application_name.starts_with(OUR_RECORDS);
    match e.common().extended_data.records().iter().filter(ours).map(stored_bytes).find(|bytes| *bytes > RECORD_BYTES) {
        None => Ok(()),
        Some(bytes) => Err(too_much(bytes, RECORD_BYTES)),
    }
}

pub(crate) fn too_much(bytes: usize, most: usize) -> String {
    tr_format!(
        "de gegevens van een object zijn te groot voor een tekening ({bytes} van ten hoogste {most} bytes); er is niets geschreven",
        "the data of one object is too large for a drawing ({bytes} of at most {most} bytes); nothing was written"
    )
}

pub(crate) fn can_be_stored(string: &str) -> bool {
    can_stand_whole(string) || split(string).is_some()
}

pub(crate) fn pieces_left_of(e: &EntityType, key: &str) -> usize {
    e.common().extended_data.records().iter().flat_map(|record| &record.values).filter_map(Piece::of_value).filter(|piece| piece.key == key).count()
}

pub(crate) fn complete(key: &str, list: String) -> String {
    if cut_by_an_older_version(key, &list) { list + ";" } else { list }
}

pub(crate) fn cut_by_an_older_version(key: &str, value: &str) -> bool {
    key.len() + 1 + value.len() == LONGEST_STRING
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(strings: &[String]) -> ExtendedDataRecord {
        ExtendedDataRecord { application_name: "OPENINFRA".into(), values: strings.iter().cloned().map(XDataValue::String).collect() }
    }

    fn strings(record: &ExtendedDataRecord) -> Vec<&str> {
        record.values.iter().map(|value| match value {
            XDataValue::String(string) => string.as_str(),
            _ => unreachable!(),
        }).collect()
    }

    #[test]
    fn a_long_text_comes_back_whole_and_a_short_one_is_left_as_it_was() {
        for text in ["a b ".repeat(250), "é".repeat(400), "😀=#1/2".repeat(200), "x".repeat(20_000), format!("{} ", "y".repeat(300)).repeat(3), "z".repeat(LONGEST_STRING - "omschrijving=".len())] {
            let given = record(&["bron=BGT".into(), format!("omschrijving={text}"), "naam#1/2=kort".into(), "naam#2/2=ook".into()]);
            let written = split_record(&given).unwrap();
            assert!(strings(&written).iter().all(|string| string.len() <= LONGEST_STRING && width(string) <= LONGEST_STRING));
            assert_eq!(joined_record(&written).unwrap(), given);
        }
        let list = "1".repeat(LONGEST_STRING - "pvi=".len());
        assert!(cut_by_an_older_version("pvi", &list) && !cut_by_an_older_version("pvi", &complete("pvi", list.clone())));
        let short = record(&[format!("omschrijving={}", "x".repeat(241)), "naam#1/2=kort".into()]);
        assert_eq!((split_record(&short), joined_record(&short)), (None, None));
    }

    #[test]
    fn pieces_are_only_joined_when_all_of_one_writing_are_there() {
        let whole = split_record(&record(&[format!("pvi={}", "1.000:2.000;".repeat(60))])).unwrap();
        let all: Vec<String> = strings(&whole).into_iter().map(str::to_owned).collect();
        for missing in 0..all.len() {
            let mut rest = all.clone();
            rest.remove(missing);
            assert_eq!(joined_record(&record(&rest)), None);
        }
        let beside_the_plain_key = [vec!["pvi=0:1;2:3".to_owned()], all.clone()].concat();
        assert_eq!(joined_record(&record(&beside_the_plain_key)), None);
        let written_over = [vec![format!("pvi={}", "9.000:8.000;".repeat(30))], all].concat();
        let written = split_record(&record(&written_over)).unwrap();
        assert_eq!(joined_record(&written).unwrap(), record(&written_over[..1]));
    }
}
