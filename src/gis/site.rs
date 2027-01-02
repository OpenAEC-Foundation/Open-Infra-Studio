use serde::{Deserialize, Serialize};

use super::crs::{self, XY};
use crate::lang::{tr, tr_format};

const SIZE_ERROR_AT_A_ZONE_EDGE: f64 = 0.001;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DrawingScale {
    Crs,
    Legacy(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Site {
    pub region: crate::localisation::Region,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub region_chosen: bool,
    pub label: String,
    pub lon: f64,
    pub lat: f64,
    #[serde(deserialize_with = "catalogue_code")]
    pub crs: String,
    #[serde(default = "chosen_unless_it_says_otherwise")]
    pub crs_chosen: bool,
    #[serde(default)]
    pub crs_proj4: String,
    #[serde(default)]
    pub crs_name: String,
    #[serde(default)]
    pub crs_frame: String,
    pub origin_e: f64,
    pub origin_n: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub origin_given: bool,
    pub width: f64,
    pub height: f64,
    pub absolute: bool,
    #[serde(default)]
    pub drawing_scale: Option<DrawingScale>,
}

fn chosen_unless_it_says_otherwise() -> bool {
    true
}

pub enum Place<'a> {
    Degrees { lon: f64, lat: f64, country: &'a str },
    Coordinates(XY),
}

fn catalogue_code<'de, D: serde::Deserializer<'de>>(stored: D) -> Result<String, D::Error> {
    let code = String::deserialize(stored)?;
    Ok(crs::known(&code).map_or(code, |info| info.code))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Metric(XY);

impl Metric {
    pub fn from_metres(metres: XY) -> Metric {
        Metric(metres)
    }

    pub fn metres(self) -> XY {
        self.0
    }

    pub fn distance(self, other: Metric) -> f64 {
        (other[0] - self[0]).hypot(other[1] - self[1])
    }

    pub fn moved(self, east: f64, north: f64) -> Metric {
        Metric([self[0] + east, self[1] + north])
    }

    pub fn towards(self, other: Metric, fraction: f64) -> Metric {
        Metric([self[0] + (other[0] - self[0]) * fraction, self[1] + (other[1] - self[1]) * fraction])
    }
}

impl std::ops::Index<usize> for Metric {
    type Output = f64;

    fn index(&self, axis: usize) -> &f64 {
        &self.0[axis]
    }
}

impl Default for Site {
    fn default() -> Self {
        let rd = crs::ensure("EPSG:28992").expect("RD New is built in");
        Site {
            region: crate::localisation::Region::Netherlands,
            region_chosen: false,
            label: "Grote Kerk, Dordrecht".into(),
            lon: 4.660_612,
            lat: 51.814_158,
            crs_frame: crs::known_frame(&rd.code).unwrap_or_default(),
            crs: rd.code,
            crs_chosen: false,
            crs_proj4: rd.proj4,
            crs_name: rd.name,
            origin_e: 104_897.46,
            origin_n: 425_309.77,
            origin_given: false,
            width: 500.0,
            height: 500.0,
            absolute: true,
            drawing_scale: Some(DrawingScale::Crs),
        }
    }
}

impl Site {
    pub fn from_record(json: &str) -> Option<Self> {
        let mut site: Self = serde_json::from_str(json).ok()?;
        site.register_crs();
        if site.drawing_scale.is_none() {
            site.drawing_scale = Some(if site.crs_unit_in_metres() == 1.0 {
                DrawingScale::Crs
            } else {
                DrawingScale::Legacy(site.crs.clone())
            });
        }
        Some(site)
    }

    pub fn for_region(region:crate::localisation::Region)->Self {
        let mut site=Self::default();site.region=region;
        if region!=crate::localisation::Region::Netherlands {
            let (lon,lat)=if region==crate::localisation::Region::UnitedStates {(-77.0365,38.8977)}else{(0.,0.)};
            site.lon=lon;site.lat=lat;site.label="Project location".into();
            site.use_crs(&super::crs::suggest(lon,lat)).expect("a suggested system is built in");
        }
        site
    }
    pub fn reproject_origin(&mut self) -> Result<(), String> {
        let info = crs::ensure(&self.crs)?;
        self.crs = info.code;
        let [e, n] = crs::transform("EPSG:4326", &self.crs, [self.lon, self.lat])?;
        self.crs_proj4 = info.proj4;
        self.crs_name = info.name;
        self.crs_frame = crs::known_frame(&self.crs).unwrap_or_default();
        self.origin_e = (e * 1000.0).round() / 1000.0;
        self.origin_n = (n * 1000.0).round() / 1000.0;
        self.origin_given = false;
        Ok(())
    }

    pub fn outside_caution(&self) -> Option<String> {
        if crs::reaches(&self.crs, self.lon, self.lat) {
            return None;
        }
        let near = crs::comes_near(&self.crs, self.lon, self.lat);
        if near && self.size_error().is_some_and(|error| error <= SIZE_ERROR_AT_A_ZONE_EDGE) {
            return None;
        }
        let fitting = crs::suggest(self.lon, self.lat);
        let advice = (!near || crs::known_frame(&self.crs) == crs::known_frame(&fitting)).then(|| format!(" {} {fitting}.", tr("Hier past", "What fits here is"))).unwrap_or_default();
        Some(format!("{} {}: {}.{advice}",
            tr("Let op: deze plek ligt buiten het gebied van", "Note: this place lies outside the area of"), self.crs,
            tr("maten en ligging kunnen er afwijken", "sizes and positions can be off there")))
    }

    fn size_error(&self) -> Option<f64> {
        let scale = super::terrain::scale_at(&self.crs, self.lon, self.lat)? * crs::metres_per_unit(&self.crs)?;
        Some((scale - 1.0).abs())
    }

    pub fn position_caution(&self, conversions: &crs::Placement) -> Option<String> {
        let Some(left_out) = crs::datum_shift_left_out([self.lon, self.lat], &self.crs, [self.origin_e, self.origin_n]) else {
            return conversions.shortfall(&self.crs);
        };
        let reason = match left_out {
            crs::ShiftLeftOut::SavedWithoutShift => return Some(crate::lang::tr_format!(
                "De projectlocatie is opgeslagen zonder de verschuiving tussen WGS 84 en {}. Het opgeslagen basispunt is behouden. Nieuwe gegevens kunnen daardoor naast eerdere imports liggen.",
                "The project location was saved without the shift between WGS 84 and {}. The saved origin was kept. New data may therefore be offset from earlier imports.",
                self.crs
            )),
            crs::ShiftLeftOut::NoConversionKnown => tr("er is geen omzetting bekend", "no conversion is known"),
            crs::ShiftLeftOut::GridMissing => tr("het correctiegrid ontbrak. Maak verbinding met internet en kies het stelsel opnieuw", "the correction grid was missing. Connect to the internet and choose the CRS again"),
        };
        Some(format!("{} {} {}: {reason}. {}",
            tr("Het verschil tussen WGS 84 en", "The shift between WGS 84 and"), self.crs, tr("is niet verrekend", "is not applied"),
            tr("Hoe ver de ligging daardoor afwijkt is onbekend; bij een ouder landelijk stelsel kan dat honderden meters zijn. Controleer het basispunt.",
               "How far off the position is as a result is unknown; with an older national system it can be hundreds of metres. Check the origin.")))
    }

    pub fn use_crs(&mut self, code: &str) -> Result<(), String> {
        let code = crs::ensure(code)?.code;
        let mut next = self.clone();
        if self.origin_given && next.set_origin(self.origin_e, self.origin_n).is_ok() && code == self.crs {
            *self = next;
            return Ok(());
        }
        next.crs = code;
        next.reproject_origin()?;
        if self.crs_unit_in_metres() != next.crs_unit_in_metres() {
            let [width, height] = self.size_in_metres();
            next.set_size_in_metres(width, height);
        }
        *self = next;
        Ok(())
    }

    pub fn choose_crs(&mut self, code: &str) -> Result<(), String> {
        self.use_crs(code)?;
        self.crs_chosen = true;
        Ok(())
    }

    pub fn place(&mut self, at: Place, still_open: bool) -> Result<(), String> {
        let mut next = self.clone();
        match at {
            Place::Degrees { lon, lat, country } => {
                (next.lon, next.lat, next.origin_given) = (lon, lat, false);
                let code = if still_open && !next.crs_chosen { crs::suggest_for(country, lon, lat) } else { next.crs.clone() };
                next.use_crs(&code)?;
            }
            Place::Coordinates([e, n]) => {
                next.set_origin(e, n)?;
                next.reproject_origin()?;
                next.set_origin(e, n)?;
            }
        }
        if still_open && !next.region_chosen {
            next.region = crate::localisation::Region::at(next.lon, next.lat);
        }
        *self = next;
        Ok(())
    }

    pub fn cut_to(&self, bbox: [f64; 4]) -> Result<Site, String> {
        let mut part = self.clone();
        part.set_origin((bbox[0] + bbox[2]) / 2.0, (bbox[1] + bbox[3]) / 2.0)?;
        part.width = bbox[2] - bbox[0];
        part.height = bbox[3] - bbox[1];
        Ok(part)
    }

    pub fn set_origin(&mut self, e: f64, n: f64) -> Result<(), String> {
        let [lon, lat] = crs::transform(&self.crs, "EPSG:4326", [e, n])?;
        self.origin_e = e;
        self.origin_n = n;
        self.origin_given = true;
        self.lon = lon;
        self.lat = lat;
        Ok(())
    }

    pub fn register_crs(&self) {
        if !self.crs_proj4.is_empty() {
            crs::register(crs::CrsInfo {
                code: self.crs.clone(),
                name: if self.crs_name.is_empty() { self.crs.clone() } else { self.crs_name.clone() },
                region: "tekening".into(),
                proj4: self.crs_proj4.clone(),
            });
        }
        if !self.crs_frame.is_empty() {
            crs::register_frame(&self.crs, &self.crs_frame);
        }
    }

    pub fn bbox(&self) -> [f64; 4] {
        [
            self.origin_e - self.width / 2.0,
            self.origin_n - self.height / 2.0,
            self.origin_e + self.width / 2.0,
            self.origin_n + self.height / 2.0,
        ]
    }

    pub fn bbox_lonlat(&self) -> Result<[f64; 4], String> {
        super::globe::lonlat(self.bbox(), &crs::Transformer::new(&self.crs, "EPSG:4326")?)
    }

    fn offset(&self) -> XY {
        if self.absolute { [0.0, 0.0] } else { [self.origin_e, self.origin_n] }
    }

    pub fn crs_unit_in_metres(&self) -> f64 {
        crs::plane_unit_in_metres(&self.crs)
    }

    fn legacy_scale(&self) -> bool {
        matches!(&self.drawing_scale, Some(DrawingScale::Legacy(code)) if code == &self.crs)
    }

    pub fn scale_notice(&self) -> Option<String> {
        self.legacy_scale().then(|| {
            let in_feet = (self.crs_unit_in_metres() - 0.3048).abs() < 1e-5;
            let unit = if in_feet { "ft, ft², ft³".to_owned() } else { tr_format!("eenheden van {}", "units of {}", self.crs) };
            tr_format!(
                "Oude schaal: lees m, m² en m³ op de projectcoördinaten als {unit}. Werk uit LandXML staat in ware meters. Op ware maat verder: exporteer naar GeoJSON en importeer dat in een nieuwe tekening. Alleen de plattegrond komt zo mee: hoogtes houden hun getal, en terrein, profielen, corridors en LandXML maak of lees je daar opnieuw.",
                "Legacy scale: at the project coordinates, read m, m² and m³ as {unit}. Work from LandXML is in true metres. To go on at true scale, export to GeoJSON and import that in a new drawing. Only the plan comes along: heights keep their numbers, and ground, profiles, corridors and LandXML have to be made or read in again there."
            )
        })
    }

    pub fn drawing_metres_per_unit(&self) -> f64 {
        if self.legacy_scale() { 1.0 } else { self.crs_unit_in_metres() }
    }

    pub fn height_unit(&self, stated: Option<super::units::Stated>, crs: &str) -> crs::HeightUnit {
        if self.legacy_scale() { crs::HeightUnit::METRE } else { crs::HeightUnit::in_file(stated, crs) }
    }

    pub fn drawing_size_in_metres(&self) -> [f64; 2] {
        let unit = self.drawing_metres_per_unit();
        [self.width * unit, self.height * unit]
    }

    pub fn names_same_place(&self, other: &Site) -> bool {
        const DEGREES: f64 = 1e-9;
        self.crs == other.crs
            && self.absolute == other.absolute
            && self.legacy_scale() == other.legacy_scale()
            && (self.lon - other.lon).abs() <= DEGREES
            && (self.lat - other.lat).abs() <= DEGREES
    }

    pub fn places_like(&self, other: &Site) -> bool {
        const MILLIMETRES: f64 = 0.002;
        let (here, there) = (self.offset(), other.offset());
        let reach = MILLIMETRES / self.drawing_metres_per_unit();
        self.crs == other.crs
            && self.legacy_scale() == other.legacy_scale()
            && (here[0] - there[0]).abs() <= reach
            && (here[1] - there[1]).abs() <= reach
    }

    pub fn metres_to_crs(&self, metres: f64) -> f64 {
        metres / self.crs_unit_in_metres()
    }

    pub fn size_in_metres(&self) -> [f64; 2] {
        let unit = self.crs_unit_in_metres();
        [self.width * unit, self.height * unit]
    }

    pub fn rounded_size_in_metres(&self) -> [f64; 2] {
        self.size_in_metres().map(|m| (m * 1000.0).round() / 1000.0)
    }

    pub fn set_size_in_metres(&mut self, width: f64, height: f64) {
        let unit = self.crs_unit_in_metres();
        self.width = width / unit;
        self.height = height / unit;
    }

    pub fn placing(&self, unit_factor: f64) -> impl Fn(XY) -> XY {
        let (o, f) = (self.offset(), unit_factor * self.drawing_metres_per_unit());
        move |p| [(p[0] - o[0]) * f, (p[1] - o[1]) * f]
    }

    pub fn to_drawing(&self, p: XY, unit_factor: f64) -> XY {
        self.placing(unit_factor)(p)
    }

    pub fn from_drawing(&self, p: XY, unit_factor: f64) -> XY {
        let (o, f) = (self.offset(), unit_factor * self.drawing_metres_per_unit());
        [p[0] / f + o[0], p[1] / f + o[1]]
    }

    pub fn metric(&self, coordinates: XY) -> Metric {
        Metric(coordinates.map(|v| v * self.drawing_metres_per_unit()))
    }

    pub fn coordinates(&self, place: Metric) -> XY {
        place.0.map(|v| v / self.drawing_metres_per_unit())
    }

    pub fn drawing_rect(&self, unit_factor: f64) -> [f64; 4] {
        let [a, b, c, d] = self.bbox();
        let p = self.to_drawing([a, b], unit_factor);
        let q = self.to_drawing([c, d], unit_factor);
        [p[0], p[1], q[0], q[1]]
    }
}

pub fn envelope(b: [f64; 4], t: &crs::Transformer) -> Result<[f64; 4], String> {
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    const N: usize = 8;
    for i in 0..=N {
        let f = i as f64 / N as f64;
        for p in [
            [b[0] + (b[2] - b[0]) * f, b[1]],
            [b[0] + (b[2] - b[0]) * f, b[3]],
            [b[0], b[1] + (b[3] - b[1]) * f],
            [b[2], b[1] + (b[3] - b[1]) * f],
        ] {
            let q = t.probe(p)?;
            minx = minx.min(q[0]);
            miny = miny.min(q[1]);
            maxx = maxx.max(q[0]);
            maxy = maxy.max(q[1]);
        }
    }
    Ok([minx, miny, maxx, maxy])
}

pub fn unit_factor_for_insunits(insunits: i64) -> f64 {
    match insunits {
        4 => 1000.0,
        5 => 100.0,
        14 => 10.0,
        7 => 0.001,
        1 => 1.0 / 0.0254,
        2 => 1.0 / 0.3048,
        21 => 3937.0 / 1200.0,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_survey_foot_is_not_the_international_foot() {
        assert!((unit_factor_for_insunits(21)-3937./1200.).abs()<1e-12);
        assert!((unit_factor_for_insunits(21)-unit_factor_for_insunits(2)).abs()>0.000001);
    }
    #[test]
    fn region_persists_without_changing_geometry_and_old_sites_remain_readable() {
        let mut site=Site::default();let bbox=site.bbox();let origin=[site.origin_e,site.origin_n];
        site.region=crate::localisation::Region::UnitedStates;
        let encoded=serde_json::to_value(&site).unwrap();
        let read:Site=serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(read.region,crate::localisation::Region::UnitedStates);assert_eq!(read.bbox(),bbox);assert_eq!([read.origin_e,read.origin_n],origin);
        let mut old=encoded;old.as_object_mut().unwrap().remove("region");
        assert_eq!(serde_json::from_value::<Site>(old).unwrap().region,crate::localisation::Region::Netherlands);
        let mut future=serde_json::to_value(&site).unwrap();future["region"]="future-region".into();
        let read:Site=serde_json::from_value(future).unwrap();assert_eq!(read.region,crate::localisation::Region::International);assert_eq!(read.bbox(),bbox);
        let us=Site::for_region(crate::localisation::Region::UnitedStates);assert_eq!(us.crs,"EPSG:32618");assert!(us.lon< -70.);
    }

    #[test]
    fn default_site_is_dordrecht_grote_kerk() {
        let s = Site::default();
        assert_eq!(s.crs, "EPSG:28992");
        let [e, n] = crs::transform("EPSG:4326", &s.crs, [s.lon, s.lat]).unwrap();
        assert!((s.origin_e - e).abs() < 1.0 && (s.origin_n - n).abs() < 1.0, "{} {} is not {e} {n}", s.origin_e, s.origin_n);
    }

    #[test]
    fn relative_and_absolute_mapping() {
        let mut s = Site::default();
        s.set_origin(136_100.0, 455_900.0).unwrap();
        s.absolute = true;
        assert_eq!(s.to_drawing([136_110.0, 455_905.0], 1.0), [136_110.0, 455_905.0]);
        s.absolute = false;
        assert_eq!(s.to_drawing([136_110.0, 455_905.0], 1000.0), [10_000.0, 5_000.0]);
        assert_eq!(s.from_drawing([10_000.0, 5_000.0], 1000.0), [136_110.0, 455_905.0]);
    }
}
