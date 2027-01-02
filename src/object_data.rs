use ocs_plugin_api::host::{codec::EntityType, ExtendedDataRecord, XDataValue};

use crate::gis::vector::AreaId;

pub(crate) mod pieces;

pub const PART_APP: &str = "OPENINFRA-PART";
pub const BUILDING_APP: &str = "OPENINFRA-BUILDING";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Outline(AreaId),
    Hole(AreaId),
    Symbol,
}

impl Part {
    fn told(self) -> String {
        match self {
            Part::Outline(area) => format!("outline={:016x}", area.0),
            Part::Hole(area) => format!("hole={:016x}", area.0),
            Part::Symbol => "symbol".into(),
        }
    }

    fn read(told: &str) -> Option<Part> {
        let (word, area) = told.split_once('=').unwrap_or((told, ""));
        let area = || u64::from_str_radix(area, 16).ok().map(AreaId);
        match word {
            "outline" => area().map(Part::Outline),
            "hole" => area().map(Part::Hole),
            "symbol" => Some(Part::Symbol),
            _ => None,
        }
    }

    pub fn of(e: &EntityType) -> Option<Part> {
        let record = e.common().extended_data.get_record(PART_APP)?;
        record.values.iter().find_map(|v| match v {
            XDataValue::String(s) => Part::read(s),
            _ => None,
        })
    }

    pub fn mark(self, e: &mut EntityType) {
        let mut record = ExtendedDataRecord::new(PART_APP);
        record.add_value(XDataValue::String(self.told()));
        e.common_mut().extended_data.upsert_record(record);
    }
}

pub(crate) fn fields(e: &EntityType) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    [crate::bridge::XDATA_APP, BUILDING_APP]
        .into_iter()
        .filter_map(|app| e.common().extended_data.get_record(app))
        .flat_map(|record| &record.values)
        .filter_map(|v| match v {
            XDataValue::String(s) => s.split_once('='),
            _ => None,
        })
}

pub(crate) fn value<'a>(e: &'a EntityType, key: &str) -> Option<&'a str> {
    fields(e).rev().find_map(|(k, v)| (k == key).then_some(v))
}

pub fn data(e: &EntityType) -> std::collections::BTreeMap<String, String> {
    fields(e).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

pub(crate) struct DrawingPoint<'a> {
    pub xy: [f64; 2],
    pub number: Option<&'a str>,
    pub code: Option<&'a str>,
    pub survey: bool,
    height: Option<Height>,
}

enum Height {
    Drawing(f64),
    Metres(f64),
}

fn finite(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub(crate) struct PointRecord<'a> {
    number: Option<&'a str>,
    code: Option<&'a str>,
    z: Option<&'a str>,
    has_xy: bool,
    recorded_observation: bool,
    survey: bool,
}

impl<'a> PointRecord<'a> {
    pub fn read(layer: &str, data: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut number = None;
        let mut code = None;
        let mut has_source = false;
        let (mut x, mut y, mut z) = (None, None, None);
        for (k, v) in data {
            match k {
                "puntnummer" => number = Some(v).filter(|s| !s.trim().is_empty()),
                "bron" => has_source = !v.trim().is_empty(),
                "code" => code = Some(v),
                "x" => x = Some(v),
                "y" => y = Some(v),
                "z" => z = Some(v),
                _ => {}
            }
        }
        let legacy = layer.contains("-OG-HOOGTEPUNT-") || (layer.contains("-MEETPUNT-") && number.is_some());
        let has_xy = x.and_then(finite).is_some() && y.and_then(finite).is_some();
        Self {
            number,
            code,
            z,
            has_xy,
            recorded_observation: has_xy && (number.is_some() || has_source),
            survey: legacy || (number.is_some() && has_xy),
        }
    }

    fn height(&self, current: f64) -> Option<Height> {
        match (self.survey, self.z) {
            _ if !current.is_finite() => None,
            (true, Some(s)) if finite(s).is_none() => None,
            (true, Some(s)) if current == 0.0 && !self.recorded_observation => finite(s).map(Height::Metres),
            (true, None) if current == 0.0 && (self.number.is_some() || self.has_xy) => None,
            _ => Some(Height::Drawing(current)),
        }
    }

    pub fn legacy_height_m(&self, geometry_m: Option<f64>) -> Option<f64> {
        match self.height(geometry_m?)? {
            Height::Drawing(z) | Height::Metres(z) => Some(z),
        }
    }

    pub fn is_survey(&self) -> bool {
        self.survey
    }
}

impl<'a> DrawingPoint<'a> {
    pub fn read(e: &'a EntityType) -> Option<Self> {
        let EntityType::Point(p) = e else { return None };
        let record = PointRecord::read(&p.common.layer, fields(e));
        Some(Self {
            xy: [p.location.x, p.location.y],
            number: record.number,
            code: record.code,
            survey: record.survey,
            height: record.height(p.location.z),
        })
    }

    pub fn is_survey(e: &'a EntityType) -> bool {
        Self::read(e).is_some_and(|p| p.survey)
    }

    pub fn height_m(&self, units_per_metre: f64) -> Option<f64> {
        self.height.as_ref().map(|h| match h {
            Height::Drawing(z) => z / units_per_metre,
            Height::Metres(z) => *z,
        })
    }

    pub fn height_drawing(&self, units_per_metre: f64) -> Option<f64> {
        self.height.as_ref().map(|h| match h {
            Height::Drawing(z) => *z,
            Height::Metres(z) => z * units_per_metre,
        })
    }
}
