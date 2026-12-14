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
use crate::object_data::{self, DrawingPoint};

const ID: &str = "oi.source.v1.id";
const CREDIT: &str = "oi.source.v1.attribution";
pub(crate) const KIND: &str = "oi.source.v1.kind";
pub(crate) const FIELD: &str = "oi.source.v1.field.";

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

#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Description {
    version: u32,
    pub id: String,
    pub name: String,
    pub attribution: String,
    identifier: String,
    code: Option<String>,
    keep: Option<Vec<String>>,
    /// The CRS of the supplier's coordinates when a file declares none.
    default_crs: Option<String>,
    height: Height,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Height {
    field: String,
    unit: String,
    datum: String,
    #[serde(default)]
    system: String,
    datum_field: Option<String>,
    range_m: Option<[f64; 2]>,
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

/// Keep readable strings readable in the drawing. Other values and strings
/// that look like JSON use the JSON representation so the exchange can
/// distinguish, for example, the station code "002" from the number 2.
pub(crate) fn stored_value(value: &Value) -> String {
    if let Value::String(s) = value {
        if !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control) && serde_json::from_str::<Value>(s).is_err() {
            return s.clone();
        }
    }
    value.to_string()
}

/// Read what is still present in the drawing. A session cache would keep
/// deleted points and would lose all credits on reopening a DWG.
fn visit_recorded(mut visit: impl FnMut(&str, &str, &str) -> Result<(), String>) -> Result<(), String> {
    bridge::visit_query(serde_json::json!({"type": "POINT", "xdata_app": bridge::XDATA_APP}), |e| {
        if object_data::value(&e, KIND) != Some("survey") || !DrawingPoint::is_survey(&e) {
            return Ok(());
        }
        if let (Some(id), Some(number), Some(credit)) =
            (object_data::value(&e, ID), object_data::value(&e, "puntnummer"), object_data::value(&e, CREDIT))
        {
            visit(id, number, credit)?;
        }
        Ok(())
    })
}

pub(crate) fn append_credits(credits: &mut Vec<String>) -> Result<(), String> {
    visit_recorded(|_, _, credit| {
        if !credits.iter().any(|c| c == credit) {
            credits.push(credit.to_owned());
        }
        Ok(())
    })
}

#[derive(Default)]
pub(crate) struct Heights {
    pub known: usize,
    range: Option<[f64; 2]>,
}

impl Heights {
    fn add(&mut self, z: Option<f64>) {
        if let Some(z) = z {
            self.known += 1;
            let [lo, hi] = self.range.get_or_insert([z, z]);
            *lo = lo.min(z);
            *hi = hi.max(z);
        }
    }

    pub fn summary(&self, count: usize) -> String {
        let mut summary = format!("{} {} · {} {}", self.known, tr("met hoogte", "with height"),
            count - self.known, tr("zonder hoogte", "without height"));
        if let Some([lo, hi]) = self.range {
            summary.push_str(&format!(" · {lo:.3} … {hi:.3} m"));
        }
        summary
    }
}

impl Description {
    pub fn load(key: &str) -> Result<Self, String> {
        if key.to_ascii_lowercase().ends_with(".json") {
            let bytes = std::fs::read(key).map_err(|e| format!("{key}: {e}"))?;
            let profile: Self = serde_json::from_slice(&bytes).map_err(|e| format!("{key}: {e}"))?;
            profile.settings()?;
            if catalogue()?.iter().any(|p| p.id == profile.id && *p != profile) {
                return Err(format!("{} '{}'", tr("Kies een eigen bron-ID in plaats van", "Choose a unique source ID instead of"), profile.id));
            }
            return Ok(profile);
        }
        catalogue()?.iter().find(|p| p.id == key).cloned().ok_or_else(||
            tr_format!("Onbekende meetpuntbeschrijving '{key}'.", "Unknown survey description '{key}'."))
    }

    fn settings(&self) -> Result<(HeightReference, f64), String> {
        let h = &self.height;
        if self.version != 1 {
            return Err(tr("Gebruik versie 1 van de meetpuntbeschrijving.", "Use version 1 of the survey description.").into());
        }
        for (key, value) in [("id", &self.id), ("name", &self.name), ("attribution", &self.attribution),
            ("identifier", &self.identifier), ("height.field", &h.field), ("height.datum", &h.datum)]
        {
            if value.trim().is_empty() || value.trim() != value {
                return Err(format!("{key} · {}", tr("Vul een waarde in zonder spaties aan de randen.", "Provide a value without leading or trailing spaces.")));
            }
        }
        if self.id.to_ascii_lowercase().ends_with(".json") || self.identifier == h.field {
            return Err(tr("Kies een bron-ID zonder .json en aparte velden voor nummer en hoogte.",
                "Choose a source ID without .json and distinct fields for point ID and height.").into());
        }
        if self.code.iter().chain(&h.datum_field).chain(self.keep.iter().flatten()).any(|s| s.trim().is_empty()) {
            return Err(tr("Lege veldnaam in code, datum_field of keep.", "Empty field name in code, datum_field or keep.").into());
        }
        if self.default_crs.as_deref().is_some_and(|c| epsg(c).is_none()) {
            return Err(tr("Geef default_crs als EPSG:nnnn.", "Specify default_crs as EPSG:nnnn.").into());
        }
        if h.missing.iter().any(|v| !v.is_string() && !v.is_number() && !v.is_null()) {
            return Err(tr("Geef in missing tekst, getallen of null.", "Use strings, numbers or null in missing.").into());
        }
        if h.range_m.is_some_and(|[lo, hi]| lo > hi || !lo.is_finite() || !hi.is_finite()) {
            return Err(tr("Geef range_m als [minimum, maximum] in meters.", "Specify range_m as [minimum, maximum] in metres.").into());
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
            format!("{} '{}' · mm, cm, dm, m, km, foot, usSurveyFoot", tr("Onbekende hoogte-eenheid", "Unknown height unit"), h.unit))?;
        Ok((reference, factor))
    }

    pub fn summary(&self) -> String {
        let h = &self.height;
        format!("{} {} · {} {} ({}) · {}", tr("Nummer", "ID"), self.identifier,
            tr("Hoogte", "Height"), h.field, h.unit, h.datum)
    }

    /// The CRS of the coordinates ([`coordinate_crs`]), with the supplier's
    /// from this description for a file that declares none.
    pub fn source_crs(&self, data: &FileData, chosen: Option<&str>) -> Result<String, String> {
        coordinate_crs(data, chosen, self.default_crs.as_deref())
    }

    /// Whether this description fits the file: one Point per observation,
    /// every field it names present on every observation, and coordinates
    /// that can be in the source CRS. Answers with that CRS, else with the
    /// first misfit. The dialog only offers descriptions that fit, and the
    /// command refuses one that does not, with this reason.
    pub fn fits(&self, data: &FileData, chosen: Option<&str>) -> Result<String, String> {
        let fields: Vec<&String> = [&self.identifier, &self.height.field].into_iter()
            .chain(&self.code).chain(&self.height.datum_field).collect();
        let crs = self.source_crs(data, chosen)?;
        let geographic = crs::is_geographic(&crs);
        for (i, feature) in data.features.iter().enumerate() {
            let at = |e: String| format!("{} {} · {e}", tr("Meting", "Observation"), i + 1);
            if !feature.point_geometry || feature.points.len() != 1 {
                return Err(at(tr("Gebruik Point voor een meting.", "Use a Point for each observation.").into()));
            }
            if let Some(field) = fields.iter().find(|f| !feature.props.contains_key(f.as_str())) {
                return Err(at(tr_format!("Veld '{field}' ontbreekt.", "Missing field '{field}'.")));
            }
            if geographic && feature.points.iter().any(|[x, y]| x.abs() > 180.0 || y.abs() > 90.0) {
                return Err(at(format!("{crs} · {}", tr("Controleer het bronstelsel en de lengte- en breedtegraad.",
                    "Check the source CRS and longitude and latitude."))));
            }
        }
        if data.features.is_empty() {
            return Err(tr("Geen meetpunten gevonden.", "No survey points found.").into());
        }
        Ok(crs)
    }

    fn observation(&self, feature: &Feature, factor: f64) -> Result<SurveyPoint, String> {
        let [xy] = feature.points.as_slice() else {
            return Err(tr("Verwacht één punt per meting.", "Expected one point per observation.").into());
        };
        if !feature.point_geometry {
            return Err(tr("Gebruik Point voor een meting.", "Use a Point for each observation.").into());
        }
        let property = |field: &str| feature.props.get(field).ok_or_else(||
            tr_format!("Veld '{field}' ontbreekt.", "Missing field '{field}'."));
        let name = text(property(&self.identifier)?).filter(|s| !s.is_empty()).ok_or_else(||
            format!("{} · {}", self.identifier, tr("Vul een puntnummer in.", "Provide a point identifier.")))?;
        storable("puntnummer", &name).map_err(|e| format!("{} · {e}", self.identifier))?;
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
        // A marker matches only a value of its own JSON type: the text "0"
        // as marker leaves a measured number 0 alone, and the number -9999
        // matches -9999.0.
        let missing = |m: &Value| match (m, raw) {
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            _ => m == raw,
        };
        let z = if raw.is_null() || h.missing.iter().any(missing) {
            None
        } else {
            let z = number(raw).map(|z| z * factor).filter(|z| z.is_finite()).ok_or_else(||
                format!("{name} · {} {} = {raw}", tr("Ongeldige hoogte", "Invalid height"), h.field))?;
            let [lo, hi] = h.range_m.unwrap_or([-500.0, 9000.0]);
            if !(lo..=hi).contains(&z) {
                return Err(format!("{name} · {} = {z} m · [{lo}, {hi}] m · {}", h.field,
                    tr("Controleer unit, missing en range_m.", "Check unit, missing and range_m.")));
            }
            Some(z)
        };
        let [e, n] = *xy;
        Ok(SurveyPoint { name, e, n, z, code })
    }

    fn complete(data: &FileData) -> Result<(), String> {
        if data.format != "GeoJSON" || data.skipped != 0 || !data.warnings.is_empty() {
            return Err(data.report(tr("Gebruik een volledig GeoJSON-puntenbestand.", "Use a complete GeoJSON point file.").into()));
        }
        Ok(())
    }

    /// Everything the import checks, before it draws anything. The dialog
    /// runs it on the file worker to show the outcome before the designer
    /// commits; the import runs it again on the drawing as it is then.
    pub fn check(&self, site: &Site, path: &Path, data: &FileData, chosen: Option<&str>) -> Result<Plan, String> {
        Self::complete(data)?;
        let source_crs = self.fits(data, chosen)?;
        let (reference, factor) = self.settings()?;
        crs::ensure(&source_crs).map_err(|e| format!("{} {source_crs} · {e}", tr("Kan bronstelsel niet laden", "Cannot load source CRS")))?;
        if !crs::in_metres(&site.crs)? {
            return Err(tr("Kies een projectstelsel in meters voor meetpunten.", "Choose a project CRS in metres for survey points.").into());
        }
        // A point may only land where the program can vouch for it.
        let transform = crs::Transformer::verified(&source_crs, &site.crs)?;
        let source = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        storable("bron", &source)?;
        let provenance = [
            (KIND, "survey"),
            (ID, self.id.as_str()),
            (CREDIT, self.attribution.as_str()),
            ("oi.source.v1.identifier", self.identifier.as_str()),
            ("oi.source.v1.crs", source_crs.as_str()),
            ("oi.source.v1.height", self.height.field.as_str()),
            ("oi.source.v1.unit", self.height.unit.as_str()),
        ];
        for (key, value) in provenance {
            storable(key, value)?;
        }
        // Validate the entire delivery before creating layers or entities.
        // Supplier keys never enter the application's own key space.
        let mut names = HashSet::new();
        let mut rows = Vec::with_capacity(data.features.len());
        let mut heights = Heights::default();
        let [west, south, east, north] = site.bbox();
        let mut nearest = f64::INFINITY;
        for (i, feature) in data.features.iter().enumerate() {
            let mut point = self.observation(feature, factor)
                .map_err(|e| format!("{} {} · {e}", tr("Meting", "Observation"), i + 1))?;
            [point.e, point.n] = transform.apply([point.e, point.n])?;
            if !point.e.is_finite() || !point.n.is_finite() {
                return Err(format!("{} '{}'", tr("Ongeldige positie van punt", "Invalid location of point"), point.name));
            }
            if !names.insert(point.name.clone()) {
                return Err(format!("{} '{}'", tr("Dubbel puntnummer", "Duplicate point ID"), point.name));
            }
            heights.add(point.z);
            let dx = (west - point.e).max(point.e - east).max(0.0);
            let dy = (south - point.n).max(point.n - north).max(0.0);
            nearest = nearest.min(dx.hypot(dy));
            let mut fields: Vec<_> = provenance.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            for (key, value) in &feature.props {
                let required = key == &self.identifier || key == &self.height.field
                    || self.code.as_ref() == Some(key) || self.height.datum_field.as_ref() == Some(key);
                if !required && self.keep.as_ref().is_some_and(|keep| !keep.contains(key)) {
                    continue;
                }
                let field = format!("{FIELD}{key}");
                let value = stored_value(value);
                storable(&field, &value).map_err(|e| {
                    let remedy = if required { "" } else { tr(" Kies de extra velden met keep.", " Select the extra fields with keep.") };
                    format!("{} · {e}{remedy}", point.name)
                })?;
                fields.push((field, value));
            }
            // A DWG cannot keep a larger record: the drawing could not be
            // saved. Keep every native field and refuse rather than drop
            // supplier attributes without notice.
            let bytes = bridge::object_data_bytes(&landmeten::survey_record(&point, &source, &reference, &fields));
            if bytes > bridge::OBJECT_DATA_MAX_BYTES {
                return Err(format!("{} · {bytes} > {} bytes · {}", point.name, bridge::OBJECT_DATA_MAX_BYTES, tr(
                    "De velden van dit punt passen niet in de objectgegevens van een DWG. Kies de extra velden met keep.",
                    "The fields of this point do not fit in the object data of a DWG. Select the extra fields with keep.")));
            }
            rows.push((point, fields));
        }
        // A survey can straddle the area or provide control points just
        // beyond it. Do not silently transform a remote delivery as local.
        if nearest > site.width.hypot(site.height) {
            return Err(format!("{source_crs} → {} · {:.0} m · {}", site.crs, nearest,
                tr("Het dichtstbijzijnde punt ligt ver buiten het projectgebied. Controleer X/Y, het bronstelsel en het gebied.",
                    "The closest point is far outside the project area. Check X/Y order, source CRS and project area.")));
        }
        let plan = Plan { id: self.id.clone(), source, source_crs, project_crs: site.crs.clone(), reference, rows, heights };
        plan.unrecorded()?;
        Ok(plan)
    }

    pub fn place_file(&self, site: &Site, path: &Path, data: &FileData, chosen: Option<&str>) -> Result<String, String> {
        let plan = self.check(site, path, data, chosen)?;
        let mut ctx = Ctx::new(&civiel::settings())?;
        ctx.site = Some(site.clone());
        let mut out = Out::default();
        let count = landmeten::draw_observations(&ctx, plan.rows.iter().map(|(p, f)| (p, f.as_slice())), &plan.source, &plan.reference, &mut out)?;
        let label = format!("{} {}", tr("Meetpunten", "Survey points"), plan.source);
        bridge::with_import_undo(&label, || {
            // Again under the write lock: another import may have placed
            // the same points since the check.
            plan.unrecorded()?;
            let handles = out.write_import(&label, "Landmeten")?;
            landmeten::index_points(&handles, count);
            Ok(())
        })?;
        api::note("punten", count);
        api::note("met_hoogte", plan.heights.known);
        api::note("hoogtebereik_m", plan.heights.range);
        api::note("bron", self.id.clone());
        api::note("hoogtereferentie", plan.reference.datum.clone());
        Ok(format!("{count} {} · {} · {} · {}", tr("meetpunten", "survey points"),
            plan.heights.summary(count), self.height.datum, self.attribution))
    }
}

/// What an import would draw, after every check passed.
pub(crate) struct Plan {
    /// The description's ID, under which the points are recorded.
    id: String,
    source: String,
    pub source_crs: String,
    pub project_crs: String,
    reference: HeightReference,
    rows: Vec<(SurveyPoint, Vec<(String, String)>)>,
    pub heights: Heights,
}

impl Plan {
    pub fn count(&self) -> usize {
        self.rows.len()
    }

    /// Refuse a point the drawing already has from the same description.
    fn unrecorded(&self) -> Result<(), String> {
        let names: HashSet<&str> = self.rows.iter().map(|(p, _)| p.name.as_str()).collect();
        visit_recorded(|id, number, _| {
            if id == self.id && names.contains(number) {
                return Err(format!("{id} · {number} · {}", tr("Dit meetpunt staat al in de tekening.", "This survey point is already in the drawing.")));
            }
            Ok(())
        })
    }
}

/// `EPSG:nnnn` (or CRS:84) in its normal form, else nothing.
/// The CRS of a file's survey coordinates: the designer's explicit choice,
/// else the file's own declaration, else, when the file declares none,
/// `supplier`'s or the format's default (longitude and latitude for
/// GeoJSON). A declaration that cannot be read is not an absent one: then
/// only the designer's choice counts. An export put back reads its edited
/// survey points by the same rule, without choice or supplier.
pub(crate) fn coordinate_crs(data: &FileData, chosen: Option<&str>, supplier: Option<&str>) -> Result<String, String> {
    // The GeoJSON reader gives its default only to a file that declares nothing.
    let undeclared = data.source_crs.is_some();
    let declared = chosen.or(data.crs.as_deref())
        .or_else(|| supplier.or(data.source_crs.as_deref()).filter(|_| undeclared))
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| if data.crs.is_none() && !undeclared {
            tr("Het coördinatenstelsel in het bestand is onleesbaar. Geef de EPSG-code waarin de punten zijn gemeten.",
                "The file's coordinate system declaration cannot be read. Specify the EPSG code the points were measured in.")
        } else {
            tr("Onbekend bronstelsel. Geef de EPSG-code van het bestand.", "Unknown source CRS. Specify the file's EPSG code.")
        }.to_owned())?;
    epsg(declared).ok_or_else(|| format!("{} '{declared}' · EPSG:nnnn", tr("Onbekend bronstelsel", "Unknown source CRS")))
}

fn epsg(code: &str) -> Option<String> {
    let upper = code.trim().to_ascii_uppercase();
    let number = upper.strip_prefix("EPSG:").unwrap_or(&upper);
    (upper == "CRS:84" || (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))).then(|| crs::normalize(code))
}

/// The catalogue descriptions that fit a file, for a plain import's message.
pub(crate) fn fitting(data: &FileData, chosen: Option<&str>) -> Vec<&'static str> {
    catalogue().map(|c| c.iter().filter(|d| d.fits(data, chosen).is_ok()).map(|d| d.id.as_str()).collect()).unwrap_or_default()
}
