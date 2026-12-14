//! A delivery describes the meaning of its fields. A transport supplies
//! features in a known CRS, and the survey writer owns the drawing objects.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use crate::bridge;
use crate::civiel::{self, api, heights::HeightReference, landmeten::{self, SurveyPoint}, Ctx, Out};
use crate::gis::{crs, files::FileData, site::Site, vector::Feature};
use crate::lang::{tr, tr_format};

/// Take only a trailing option outside the filename's quotes.
pub(crate) fn split_option(args: &str) -> (&str, Option<String>) {
    let mut quoted = false;
    for (i, c) in args.char_indices().rev() {
        if c == '"' {
            quoted = !quoted;
        } else if c.is_whitespace() && !quoted {
            if let Some((key, value)) = args[i..].trim_start().split_once('=') {
                if key.eq_ignore_ascii_case("SURVEY") || key.eq_ignore_ascii_case("MEETPUNTEN") {
                    return (args[..i].trim_end(), Some(value.trim_matches('"').to_owned()));
                }
            }
            break;
        }
    }
    (args, None)
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Description {
    version: u32,
    pub id: String,
    pub name: String,
    pub attribution: String,
    identifier: String,
    code: Option<String>,
    height: Height,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Height {
    field: String,
    unit: String,
    datum: String,
    #[serde(default)]
    system: String,
    datum_field: Option<String>,
    #[serde(default)]
    missing: Vec<Value>,
}

pub(crate) fn catalogue() -> Result<&'static [Description], String> {
    static SOURCES: LazyLock<Result<Vec<Description>, String>> = LazyLock::new(|| {
        let sources: Vec<Description> = serde_json::from_str(include_str!("../assets/servers/surveys.json"))
            .map_err(|e| e.to_string())?;
        let mut ids = HashSet::new();
        for source in &sources {
            source.settings()?;
            if !ids.insert(&source.id) {
                return Err(format!("surveys.json · {} {}", tr("dubbel bronnummer", "duplicate source ID"), source.id));
            }
        }
        Ok(sources)
    });
    SOURCES.as_deref().map_err(Clone::clone)
}

// OPENINFRA has one key=value per XDATA string. Refuse an ambiguous
// delivery before writing instead of shortening identifiers or credits.
fn storable(key: &str, value: &str) -> Result<(), String> {
    if key.contains('=') || key.chars().chain(value.chars()).any(char::is_control)
        || key.len() + 1 + value.len() > 255 || value.trim().is_empty()
    {
        return Err(tr_format!("Veld '{key}' past niet in de objectgegevens.", "Field '{key}' cannot be stored in the object data."));
    }
    Ok(())
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|v| v.is_finite())
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl Description {
    pub fn load(key: &str) -> Result<Self, String> {
        if key.to_ascii_lowercase().ends_with(".json") {
            let bytes = std::fs::read(key).map_err(|e| format!("{key}: {e}"))?;
            let profile: Self = serde_json::from_slice(&bytes).map_err(|e| format!("{key}: {e}"))?;
            profile.settings()?;
            return Ok(profile);
        }
        catalogue()?.iter().find(|p| p.id == key).cloned().ok_or_else(||
            tr_format!("Onbekende meetpuntbeschrijving '{key}'.", "Unknown survey description '{key}'."))
    }

    fn settings(&self) -> Result<(HeightReference, f64), String> {
        let h = &self.height;
        if self.version != 1 || self.id.trim().is_empty() || self.name.trim().is_empty()
            || self.attribution.trim().is_empty() || self.identifier.trim().is_empty()
            || h.field.trim().is_empty() || h.datum.trim().is_empty()
            || self.code.iter().chain(&h.datum_field).any(|s| s.trim().is_empty())
            || h.missing.iter().any(|v| !v.is_string() && !v.is_number() && !v.is_null())
        {
            return Err(tr("Ongeldige meetpuntbeschrijving (versie 1).", "Invalid survey description (version 1).").into());
        }
        let reference = if h.datum.trim().eq_ignore_ascii_case("unknown") {
            if !h.system.is_empty() || h.datum_field.is_some() {
                return Err(tr("Een onbekend peil heeft geen stelsel of controleveld.", "An unknown datum cannot specify a system or a datum field.").into());
            }
            HeightReference::default()
        } else {
            HeightReference::new(&h.datum, &h.system)?
        };
        let factor = landmeten::metres_per_unit(&h.unit).ok_or_else(||
            format!("{} '{}'", tr("Onbekende hoogte-eenheid", "Unknown height unit"), h.unit))?;
        Ok((reference, factor))
    }

    pub fn summary(&self) -> String {
        let h = &self.height;
        format!("{} {} · {} {} ({}) · {}", tr("Nummer", "ID"), self.identifier,
            tr("Hoogte", "Height"), h.field, h.unit, h.datum)
    }

    fn observation(&self, feature: &Feature, transform: &crs::Transformer, factor: f64) -> Result<SurveyPoint, String> {
        let [xy] = feature.points.as_slice() else {
            return Err(tr("Verwacht één punt per meting.", "Expected one point per observation.").into());
        };
        if !feature.point_geometry {
            return Err(tr("Gebruik Point voor een meting.", "Use a Point for each observation.").into());
        }
        let property = |field: &str| feature.props.get(field).ok_or_else(||
            tr_format!("Veld '{field}' ontbreekt.", "Missing field '{field}'."));
        let name = text(property(&self.identifier)?).unwrap_or_default();
        storable("puntnummer", &name)?;
        let code = match &self.code {
            None => String::new(),
            Some(field) => match property(field)? {
                Value::Null => String::new(),
                v => text(v).ok_or_else(|| tr_format!("Ongeldige code in '{field}'.", "Invalid code in '{field}'."))?,
            }
        };
        if !code.is_empty() {
            storable("code", &code)?;
        }
        let h = &self.height;
        if let Some(key) = &h.datum_field {
            let found = property(key)?;
            if !found.as_str().is_some_and(|s| s.trim().eq_ignore_ascii_case(h.datum.trim())) {
                return Err(format!("{name} · {key} = {found} · {} {}", tr("verwacht", "expected"), h.datum));
            }
        }
        let raw = property(&h.field)?;
        let value = number(raw);
        let z = if raw.is_null() || h.missing.iter().any(|m| m == raw || value.zip(number(m)).is_some_and(|(a, b)| a == b)) {
            None
        } else {
            Some(value.map(|z| z * factor).filter(|z| z.is_finite()).ok_or_else(||
                format!("{name} · {} {} = {raw}", tr("Ongeldige hoogte", "Invalid height"), h.field))?)
        };
        let [e, n] = transform.apply(*xy)?;
        if !e.is_finite() || !n.is_finite() {
            return Err(tr_format!("Ongeldige positie van punt '{name}'.", "Invalid location of point '{name}'."));
        }
        Ok(SurveyPoint { name, e, n, z, code })
    }

    pub fn place_file(&self, site: &Site, path: &Path, data: &FileData, chosen: Option<&str>) -> Result<String, String> {
        if data.format != "GeoJSON" || data.skipped != 0 || !data.warnings.is_empty() {
            return Err(data.report(tr("Gebruik een volledig GeoJSON-puntenbestand.", "Use a complete GeoJSON point file.").into()));
        }
        let declared = chosen.or(data.crs.as_deref()).filter(|c| !c.trim().is_empty())
            .ok_or_else(|| tr("Onbekend bronstelsel. Geef de EPSG-code van het bestand.", "Unknown source CRS. Specify the file's EPSG code.").to_owned())?;
        let source = path.file_name().unwrap_or_default().to_string_lossy();
        self.place(site, &source, &data.features, &crs::normalize(declared))
    }

    fn place(&self, site: &Site, source: &str, features: &[Feature], source_crs: &str) -> Result<String, String> {
        if features.is_empty() {
            return Err(tr("Geen meetpunten gevonden.", "No survey points found.").into());
        }
        let (reference, factor) = self.settings()?;
        let transform = crs::Transformer::new(source_crs, &site.crs)?;
        let geographic = crs::is_geographic(source_crs);
        if !crs::in_metres(&site.crs)? {
            return Err(tr("Kies een projectstelsel in meters voor meetpunten.", "Choose a project CRS in metres for survey points.").into());
        }
        storable("bron", source)?;
        let provenance = [
            ("oi.source.v1.id", self.id.as_str()),
            ("oi.source.v1.attribution", self.attribution.as_str()),
            ("oi.source.v1.crs", source_crs),
            ("oi.source.v1.height", self.height.field.as_str()),
            ("oi.source.v1.unit", self.height.unit.as_str()),
        ];
        for (key, value) in provenance {
            storable(key, value)?;
        }
        // Validate the entire delivery before creating layers or entities.
        // Supplier keys never enter the application's own key space.
        let mut names = HashSet::new();
        let mut rows = Vec::with_capacity(features.len());
        let mut known = 0;
        for (i, feature) in features.iter().enumerate() {
            if geographic && feature.points.iter().any(|[x, y]| x.abs() > 180.0 || y.abs() > 90.0) {
                return Err(format!("{} {} · {source_crs} · {}", tr("Meting", "Observation"), i + 1,
                    tr("Controleer het bronstelsel en de lengte- en breedtegraad.", "Check the source CRS and longitude and latitude.")));
            }
            let point = self.observation(feature, &transform, factor)
                .map_err(|e| format!("{} {} · {e}", tr("Meting", "Observation"), i + 1))?;
            if !names.insert(point.name.clone()) {
                return Err(format!("{} '{}'", tr("Dubbel puntnummer", "Duplicate point ID"), point.name));
            }
            known += usize::from(point.z.is_some());
            let mut fields: Vec<_> = provenance.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            for (key, value) in &feature.props {
                let key = format!("oi.source.v1.field.{key}");
                let value = value.to_string();
                storable(&key, &value).map_err(|e| format!("{} · {e}", point.name))?;
                fields.push((key, value));
            }
            rows.push((point, fields));
        }
        let mut ctx = Ctx::new(&civiel::settings())?;
        ctx.site = Some(site.clone());
        let mut out = Out::default();
        let count = landmeten::draw_observations(&ctx, rows.iter().map(|(p, f)| (p, f.as_slice())), source, &reference, &mut out)?;
        let label = format!("{} {source}", tr("Meetpunten", "Survey points"));
        bridge::with_import_undo(&label, || {
            let handles = out.write_import(&label, "Landmeten")?;
            landmeten::index_points(&handles, count);
            Ok(())
        })?;
        bridge::note_source(&self.attribution);
        api::note("punten", count);
        api::note("met_hoogte", known);
        api::note("bron", self.id.clone());
        api::note("hoogtereferentie", reference.datum.clone());
        Ok(format!("{count} {} · {known} {} · {} · {}", tr("meetpunten", "survey points"),
            tr("met hoogte", "with height"), self.height.datum, self.attribution))
    }
}
