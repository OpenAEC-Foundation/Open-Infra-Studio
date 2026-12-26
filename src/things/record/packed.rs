use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use uuid::Uuid;

use crate::datum::Datum;

use super::{table_from, Elevation, Layer, Origin, Read, Reason, Record, Status, Target, Value};

pub(super) const APP: &str = "OPENINFRA_THING";
const MARKS: [&str; 2] = ["OIT1", "OIT2"];

pub(super) fn read(r: &ExtendedDataRecord) -> Read {
    match r.values.first() {
        Some(XDataValue::String(m)) if MARKS.contains(&m.as_str()) => {}
        Some(XDataValue::String(m)) if m.starts_with("OIT") => return Read::Newer(m.clone()),
        _ => return Read::Broken("no mark".into()),
    }
    match decode(&r.values[1..]) {
        Ok(record) => Read::Thing(record),
        Err(e) => Read::Broken(e),
    }
}

fn decode(v: &[XDataValue]) -> Result<Record, String> {
    let mut at = 0;
    let mut next = || {
        let value = v.get(at).ok_or("record ends early")?;
        at += 1;
        Ok::<&XDataValue, String>(value)
    };
    let kind = string(next()?)?;
    let rev = int32(next()?)? as u32;
    let fp = u64::from_le_bytes(binary(next()?)?.try_into().map_err(|_| "fingerprint size")?);
    let mut record = Record::new(&kind);
    record.rev = rev;
    record.fp = fp;
    let mut standard = None;
    let mut i = at;
    let peek_string = |i: usize| match v.get(i) {
        Some(XDataValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    while i < v.len() {
        let key = peek_string(i).ok_or_else(|| format!("value {i} is no key"))?;
        i += 1;
        let get = |i: &mut usize| {
            let value = v.get(*i).ok_or_else(|| format!("{key} ends early"));
            *i += 1;
            value
        };
        match key {
            "s" => {
                let code = int16(get(&mut i)?)?;
                record.status.push((layer_from(code / 16)?, status_from(code % 16)?));
            }
            "z" => standard = datum(get(&mut i)?)?,
            "o" => {
                let form = string(get(&mut i)?)?;
                let layer = string(get(&mut i)?)?;
                let delivery = uuid(get(&mut i)?)?;
                let row = int32(get(&mut i)?)? as u32;
                let content = u64::from_le_bytes(binary(get(&mut i)?)?.try_into().map_err(|_| "content size")?);
                record.origin = Some(Origin { form, layer, delivery, row, content, source: None, version: None, quality: None, height_order: None, more: Default::default() });
            }
            "i" | "v" | "q" => {
                let value = string(get(&mut i)?)?;
                let o = record.origin.as_mut().ok_or_else(|| format!("{key} before o"))?;
                match key {
                    "i" => o.source = Some(value),
                    "v" => o.version = Some(value),
                    _ => o.quality = Some(value),
                }
            }
            "m" => {
                let name = string(get(&mut i)?)?;
                let accuracy = real(get(&mut i)?)?;
                record.measured.insert(name, (accuracy >= 0.0).then_some(accuracy));
            }
            "w" => {
                uuid(get(&mut i)?)?;
                int32(get(&mut i)?)?;
            }
            role if role.starts_with('@') => {
                let target = match get(&mut i)? {
                    XDataValue::BinaryData(b) => Target::Thing(Uuid::from_slice(b).map_err(|e| e.to_string())?),
                    XDataValue::String(s) => Target::Source(s.clone()),
                    other => return Err(format!("relation {other:?}")),
                };
                record.relations.push((role[1..].to_string(), target));
            }
            name if is_property(name) => {
                let mut values = Vec::new();
                while let Some(XDataValue::Integer16(tag)) = v.get(i) {
                    i += 1;
                    let layer = layer_from(tag / 16)?;
                    let value = match tag % 16 {
                        0 => Value::Number(real(get(&mut i)?)?),
                        1 | 2 => Value::Text(string(get(&mut i)?)?),
                        3 => {
                            let len = int32(get(&mut i)?)? as usize;
                            let mut bytes = Vec::with_capacity(len);
                            while bytes.len() < len {
                                bytes.extend_from_slice(binary(get(&mut i)?)?);
                            }
                            Value::Table(table_from(&bytes)?)
                        }
                        4 => Value::Elevation(Elevation::new(real(get(&mut i)?)?, standard)),
                        5 => {
                            let metres = real(get(&mut i)?)?;
                            Value::Elevation(Elevation::new(metres, datum(get(&mut i)?)?))
                        }
                        r => Value::Unknown(Reason::from_code((r - 6) as u8)?),
                    };
                    values.push((layer, value));
                }
                record.properties.insert(name.to_string(), values);
            }
            other => return Err(format!("unknown key {other:?}")),
        }
    }
    Ok(record)
}

fn is_property(name: &str) -> bool {
    name.len() >= 2 && name.len() <= 64 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && name.starts_with(|c: char| c.is_ascii_lowercase())
}

fn datum(v: &XDataValue) -> Result<Option<Datum>, String> {
    match v {
        XDataValue::String(name) => Datum::named(name).map(Some).ok_or_else(|| format!("datum {name:?}")),
        other => int32(other).map(|code| (code != 0).then(|| Datum::known(code as u32))),
    }
}

fn string(v: &XDataValue) -> Result<String, String> {
    match v {
        XDataValue::String(s) => Ok(s.clone()),
        other => Err(format!("expected text, found {other:?}")),
    }
}

fn int16(v: &XDataValue) -> Result<i16, String> {
    match v {
        XDataValue::Integer16(n) => Ok(*n),
        other => Err(format!("expected 1070, found {other:?}")),
    }
}

fn int32(v: &XDataValue) -> Result<i32, String> {
    match v {
        XDataValue::Integer32(n) => Ok(*n),
        other => Err(format!("expected 1071, found {other:?}")),
    }
}

fn real(v: &XDataValue) -> Result<f64, String> {
    match v {
        XDataValue::Real(n) | XDataValue::Distance(n) | XDataValue::ScaleFactor(n) => Ok(*n),
        other => Err(format!("expected 1040, found {other:?}")),
    }
}

fn binary(v: &XDataValue) -> Result<&[u8], String> {
    match v {
        XDataValue::BinaryData(b) => Ok(b),
        other => Err(format!("expected 1004, found {other:?}")),
    }
}

fn uuid(v: &XDataValue) -> Result<Uuid, String> {
    Uuid::from_slice(binary(v)?).map_err(|e| e.to_string())
}

fn layer_from(n: i16) -> Result<Layer, String> {
    Ok(match n {
        0 => Layer::Supplied,
        1 => Layer::Corrected,
        2 => Layer::Designed,
        _ => return Err(format!("layer {n}")),
    })
}

fn status_from(n: i16) -> Result<Status, String> {
    Ok(match n {
        0 => Status::Existing,
        1 => Status::Planned,
        2 => Status::Removed,
        3 => Status::Unknown,
        4 => Status::Disused,
        5 => Status::Temporary,
        6 => Status::UnderConstruction,
        _ => return Err(format!("status {n}")),
    })
}
