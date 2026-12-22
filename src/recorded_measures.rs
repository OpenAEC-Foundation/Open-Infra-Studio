use ocs_plugin_api::host::{codec::EntityType, ExtendedDataRecord, XDataValue};

use crate::bridge::XDATA_APP;

const TRUE_SIZE: &str = "ware_maat=1";

#[derive(Clone, Copy, PartialEq)]
enum Measure {
    Slope,
    Length,
    Area,
    AreaTimesLength,
    FrameUnit,
    FrameExaggeration,
}

use Measure::*;

const RECORDED: &[(&str, &[(&str, Measure)])] = &[
    ("riool", &[("lengte", Length), ("verhang", Slope)]),
    ("rioolprofiel", FRAME),
    ("lengteprofiel", FRAME),
    ("ontwerpprofiel", &[("pvi", Length), ("boog_m", Length)]),
    ("as", &[("lengte_m", Length), ("verschuiving_m", Length)]),
    ("spoor", &[("spoorafstand_m", Length)]),
    ("rotonde", &[("diameter_m", Length)]),
    ("perceel", &[("oppervlakte_m2", Area), ("omtrek_m", Length), ("front_m", Length)]),
    ("kantlijn", &[("lengte_m", Length), ("hellingen", Slope)]),
    ("waterdruppel", &[("lengte_m", Length)]),
    ("stroomgebied", &[("oppervlakte_m2", Area)]),
    ("plas", &[("oppervlakte_m2", Area), ("volume_m3", Area)]),
    ("grondbalans", &[("transport_m3km", AreaTimesLength), ("vrij_m", Length)]),
    ("terrein", &[("max_ribbe_m", Length)]),
    ("profiel", &[("lengte_m", Length)]),
    ("bro_id", &[("station_m", Length), ("offset_m", Length)]),
    ("vehicle", &[("length_m", Length), ("min_outer_radius_m", Length)]),
];

const FRAME: &[(&str, Measure)] = &[("lengte_m", Length), ("eenheid", FrameUnit), ("overhoging", FrameExaggeration)];

impl Measure {
    fn factor(self, metres_drawn_as_one: f64) -> f64 {
        metres_drawn_as_one.powi(match self {
            Slope | FrameUnit => -1,
            Length | FrameExaggeration => 1,
            Area => 2,
            AreaTimesLength => 3,
        })
    }

    fn decimals(self, told: &str) -> Option<usize> {
        let places_a_drawing = matches!(self, FrameUnit | FrameExaggeration);
        told.split_once('.').filter(|_| !places_a_drawing).map(|(_, decimals)| decimals.len())
    }

    fn in_metres(self, told: &str, metres_drawn_as_one: f64) -> String {
        let Ok(value) = told.trim().parse::<f64>() else { return told.into() };
        let value = value * self.factor(metres_drawn_as_one);
        self.decimals(told).map_or_else(|| value.to_string(), |decimals| format!("{value:.decimals$}"))
    }

    fn list_in_metres(self, told: &str, metres_drawn_as_one: f64) -> String {
        let one = |told: &str| match told.split_once(':') {
            Some((station, height)) => format!("{}:{height}", self.in_metres(station, metres_drawn_as_one)),
            None => self.in_metres(told, metres_drawn_as_one),
        };
        told.split(';').map(one).collect::<Vec<_>>().join(";")
    }
}

fn texts(record: &ExtendedDataRecord) -> impl Iterator<Item = &str> {
    record.values.iter().filter_map(|v| match v {
        XDataValue::String(s) => Some(s.as_str()),
        _ => None,
    })
}

fn measured(record: &ExtendedDataRecord) -> Vec<(&'static str, Measure)> {
    if record.application_name != XDATA_APP {
        return Vec::new();
    }
    let named: Vec<&str> = texts(record).filter_map(|s| Some(s.split_once('=')?.0)).collect();
    let fields = RECORDED.iter().filter(|(owner, _)| named.contains(owner)).flat_map(|(_, fields)| fields.iter().copied());
    fields.filter(|(field, _)| named.contains(field)).collect()
}

pub(crate) fn read(record: &mut ExtendedDataRecord, metres_drawn_as_one: f64) {
    let measured = measured(record);
    if measured.is_empty() {
        return;
    }
    if texts(record).any(|s| s == TRUE_SIZE) {
        record.values.retain(|v| !matches!(v, XDataValue::String(s) if s == TRUE_SIZE));
        return;
    }
    for value in &mut record.values {
        let XDataValue::String(s) = value else { continue };
        let Some((field, told)) = s.split_once('=') else { continue };
        if let Some((_, measure)) = measured.iter().find(|(name, _)| *name == field) {
            *s = format!("{field}={}", measure.list_in_metres(told, metres_drawn_as_one));
        }
    }
}

pub(crate) fn write(record: &mut ExtendedDataRecord) {
    if !measured(record).is_empty() && texts(record).all(|s| s != TRUE_SIZE) {
        record.add_value(XDataValue::String(TRUE_SIZE.into()));
    }
}

pub(crate) fn of(e: &mut EntityType, change: impl Fn(&mut ExtendedDataRecord)) {
    let data = &mut e.common_mut().extended_data;
    let Some(mut record) = data.get_record(XDATA_APP).cloned() else { return };
    change(&mut record);
    data.upsert_record(record);
}
