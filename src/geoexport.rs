//! The drawing as geodata: every element with its layer, its NLCS meaning and
//! its object data (the `OPENINFRA` XDATA) as attributes, to GeoJSON (WGS 84,
//! as RFC 7946 asks) or a GeoPackage (in the project CRS, one table each for
//! points, lines and areas). Host-independent: it takes a document, the
//! project location and the drawing units.
//!
//! - lines, polylines (bulges as arc points), arcs, ellipses and splines
//!   become line strings; closed ones (a BGT outline, a circle) areas;
//! - hatches and solids become areas (outer boundary and islands);
//! - points, block references (symbols) and texts become points; a text
//!   keeps its value as `tekst`.
//!
//! A drawing export ([`Options::round_trip`]) also carries what the
//! geometry cannot, so Open Infra can rebuild the drawing from it (see
//! `geoimport`): a text's height and angle as `teksthoogte` and `teksthoek`,
//! and in one JSON field [`CAD_EXTRA`] the element's colour, linetype and
//! lineweight when not ByLayer, its exact shape (arcs, circles, ellipses,
//! polylines with bulges or widths, texts, symbols and hatch patterns;
//! coordinates in the export's CRS, lengths in metres, angles in degrees)
//! and the object data whose names the export's own fields take. The file
//! is marked as an Open Infra export ([`FORMAT`]), with the CRS, the
//! layers' styles and the definitions of the linetypes used.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::f64::consts::PI;
use std::path::Path;

use ocs_plugin_api::host::codec::entities::{BoundaryEdge, Hatch, HatchStyleType};
use ocs_plugin_api::host::codec::types::Matrix3;
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle, LineWeight, Vector3};
use serde_json::json;

use crate::gis::crs::{self, Transformer};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::profielkader::{self, Bounds, Frames};

pub type P3 = [f64; 3];

#[derive(Clone, Debug, PartialEq)]
pub enum Geom {
    /// A surveyed position without an observed height.
    Point2D([f64; 2]),
    Point(P3),
    Line(Vec<P3>),
    /// Outer ring first, then islands; rings closed (first = last).
    Polygon(Vec<Vec<P3>>),
}

impl Geom {
    pub(crate) fn point([x, y]: [f64; 2], z: Option<f64>) -> Self {
        match z {
            Some(z) => Self::Point([x, y, z]),
            None => Self::Point2D([x, y]),
        }
    }

    /// Its bounds in plan.
    pub fn bounds(&self) -> Bounds {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut add = |p: &P3| b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        match self {
            Geom::Point2D([x, y]) => return [*x, *y, *x, *y],
            Geom::Point(p) => add(p),
            Geom::Line(v) => v.iter().for_each(&mut add),
            Geom::Polygon(r) => r.iter().flatten().for_each(&mut add),
        }
        b
    }
}

#[derive(Clone, Debug)]
pub struct GeoFeature {
    pub geom: Geom,
    pub props: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Only these elements.
    pub selection: Option<HashSet<Handle>>,
    /// Only layers whose name contains this (case-insensitive).
    pub layers: Option<String>,
    /// Also sheet and annotation (`nlcs::is_sheet_entity`); off by default.
    pub annotation: bool,
    /// A drawing export to GeoJSON or GeoPackage: also the fields Open
    /// Infra needs to rebuild the drawing (text height and angle,
    /// [`CAD_EXTRA`]). Off for other users of the features (NLCS++).
    pub round_trip: bool,
}

/// The name that marks a file as an Open Infra drawing export, and the
/// version of its fields. Version 0 is an export from before the marker
/// (recognised by its `laag`, `cad_type` and `cad_handle` fields).
pub const FORMAT: &str = "open-infra-tekening";
pub const FORMAT_VERSION: u32 = 1;
/// The `md_standard_uri` of the marker in a GeoPackage's metadata.
pub const MARKER_URI: &str = "https://github.com/OpenAEC-Foundation/Open-Infra-Studio#open-infra-tekening";

/// The field (JSON) of a drawing export with what neither the geometry nor
/// the public fields carry: `kleur`, `lijntype`, `lijndikte` and
/// `lijntypeschaal` when not ByLayer, the exact shape (`vorm`), the sort
/// key (hex) of an element whose draw order was set apart (`volgorde`), as
/// `attributen` the object data whose names the export's own fields take,
/// and the check of the geometry written (`xy_controle`, see [`geojson`] and
/// [`geopackage`]), in a GeoJSON beside the positions in the project CRS
/// (`xy`).
pub const CAD_EXTRA: &str = "cad_extra";

/// The NLCS fields of an element on an NLCS layer.
pub const NLCS_FIELDS: [&str; 5] = ["nlcs_status", "nlcs_discipline", "nlcs_hoofdgroep", "nlcs_object", "nlcs_element"];

/// Whether a drawing export made `key` only so Open Infra can rebuild the
/// drawing (from version 1 on: [`CAD_EXTRA`], and a text's `teksthoogte`
/// and `teksthoek`). A plain GIS import of a marked file leaves these out:
/// they would take the room of the element's own attributes.
pub fn restore_field(key: &str, kind: &str, layer: &str) -> bool {
    generated_field(key, kind, layer, FORMAT_VERSION) && !generated_field(key, kind, layer, 0)
}

/// A check of a GeoJSON geometry as the export wrote it (its type and its
/// longitudes and latitudes to 8 decimals): the same for the same
/// geometry, whatever transformation (an RD correction grid or not) reads
/// it. A drawing export keeps it beside the full-precision positions
/// (`xy_controle` in the [`CAD_EXTRA`]), so a restore knows whether the
/// geometry was edited elsewhere without transforming anything.
pub fn geometry_check(geometry: &serde_json::Value) -> String {
    // FNV-1a, 64 bits: stable across platforms and versions.
    fn feed(h: &mut u64, bytes: &[u8]) {
        for b in bytes {
            *h ^= u64::from(*b);
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn walk(h: &mut u64, v: &serde_json::Value) {
        match v {
            serde_json::Value::Array(a) => {
                feed(h, b"[");
                a.iter().for_each(|x| walk(h, x));
                feed(h, b"]");
            }
            serde_json::Value::Number(n) => feed(h, &((n.as_f64().unwrap_or(f64::NAN) * 1e8).round() as i64).to_le_bytes()),
            _ => feed(h, b"?"),
        }
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    feed(&mut h, geometry["type"].as_str().unwrap_or("").as_bytes());
    walk(&mut h, &geometry["coordinates"]);
    format!("{h:016x}")
}

/// A check of a geometry as a GeoPackage export wrote it (in the project
/// CRS, with its heights): a restore knows by it whether the geometry was
/// edited elsewhere.
pub fn shape_check(g: &Geom) -> String {
    let xyz = |p: &P3| json!([p[0], p[1], p[2]]);
    let (kind, coordinates) = match g {
        Geom::Point2D(p) => ("Point", json!(p)),
        Geom::Point(p) => ("Point", xyz(p)),
        Geom::Line(v) => ("LineString", json!(v.iter().map(xyz).collect::<Vec<_>>())),
        Geom::Polygon(r) => ("Polygon", json!(r.iter().map(|ring| ring.iter().map(xyz).collect::<Vec<_>>()).collect::<Vec<_>>())),
    };
    geometry_check(&json!({"type": kind, "coordinates": coordinates}))
}

/// Whether the export made `key` itself for an element of kind `kind` on
/// layer `layer`; every other field is the element's object data. `version`
/// 0 is an export from before the marker, which made fewer fields.
pub fn generated_field(key: &str, kind: &str, layer: &str, version: u32) -> bool {
    matches!(key, "laag" | "cad_type" | "cad_handle")
        || (version >= 1 && key == CAD_EXTRA)
        || (NLCS_FIELDS.contains(&key) && crate::nlcs::parse_layer(layer).is_ok())
        || (kind == "tekst" && (key == "tekst" || (version >= 1 && matches!(key, "teksthoogte" | "teksthoek"))))
        || (kind == "symbool" && key == "blok")
}

/// How a layer looked in the drawing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerStyle {
    /// [`color_text`]: an ACI number or `#rrggbb`.
    pub color: String,
    pub linetype: String,
    /// Hundredths of a millimetre.
    pub lineweight: Option<i16>,
}

/// The styles of the layers the features are on, by name.
pub type Layers = BTreeMap<String, LayerStyle>;

/// A simple linetype as the drawing defined it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinetypeDef {
    pub description: String,
    /// Signed lengths in metres: dash positive, gap negative, dot zero.
    pub pattern: Vec<f64>,
    /// It had shapes or texts, which the export leaves out.
    pub simplified: bool,
}

/// The styles an export carries: the layers' and the linetypes used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Styles {
    pub layers: Layers,
    pub linetypes: BTreeMap<String, LinetypeDef>,
}

/// Linetype names that need no definition.
pub(crate) fn builtin_linetype(name: &str) -> bool {
    let n = name.trim();
    n.is_empty() || ["CONTINUOUS", "BYLAYER", "BYBLOCK"].iter().any(|b| n.eq_ignore_ascii_case(b))
}

/// The styles of the layers `feats` use and the definitions of the
/// linetypes those layers and the exported elements use, from the
/// drawing's tables (lengths per `unit_factor` drawing units a metre).
/// Pass only full tables: a large drawing read from the shared view has
/// names without styles (`bridge::snapshot_with_partial`).
///
/// A style goes under the layer name the elements carry: the layer table
/// finds names regardless of case, so an element on `ROADS` has the style
/// of layer `Roads`, and comes back with it.
pub fn styles(doc: &CadDocument, feats: &[GeoFeature], unit_factor: f64) -> Styles {
    let f = unit_factor.max(1e-9);
    let used: BTreeSet<&str> = feats.iter().filter_map(|f| f.props.get("laag").map(String::as_str)).collect();
    let layers: Layers = used
        .iter()
        .filter_map(|name| {
            let l = doc.layers.get(name)?;
            Some((name.to_string(), LayerStyle {
                color: color_text(&l.color)?,
                linetype: l.line_type.clone(),
                lineweight: match l.line_weight {
                    LineWeight::Value(v) => Some(v),
                    _ => None,
                },
            }))
        })
        .collect();
    let handles: HashSet<&str> = feats.iter().filter_map(|f| f.props.get("cad_handle").map(String::as_str)).collect();
    let mut names: BTreeSet<String> = layers.values().map(|s| s.linetype.clone()).collect();
    for e in doc.model_space_entities() {
        let c = e.common();
        if handles.contains(format!("{:X}", c.handle.value()).as_str()) {
            names.insert(c.linetype.clone());
        }
    }
    let linetypes = names
        .into_iter()
        .filter(|n| !builtin_linetype(n))
        .filter_map(|n| {
            let lt = doc.line_types.get(&n)?;
            let pattern: Vec<f64> = lt.elements.iter().map(|e| e.length / f).collect();
            (!pattern.is_empty()).then(|| (n, LinetypeDef { description: lt.description.clone(), pattern, simplified: lt.elements.iter().any(|e| e.complex.is_some()) }))
        })
        .collect();
    Styles { layers, linetypes }
}

/// The marker of an export: the format and version, the CRS of the shapes
/// in [`CAD_EXTRA`], the layers' styles, the linetype definitions and, for
/// a GeoPackage, the attribute names its columns stand for where they
/// differ.
fn marker(crs: &str, styles: &Styles, columns: &BTreeMap<String, BTreeMap<String, String>>) -> serde_json::Value {
    let layers: serde_json::Map<String, serde_json::Value> = styles
        .layers
        .iter()
        .map(|(name, s)| (name.clone(), json!({"kleur": s.color, "lijntype": s.linetype, "lijndikte": s.lineweight})))
        .collect();
    // Earlier v1 writers filled missing survey elevations with display
    // zero. The same optional flag covers GeoJSON null and GeoPackage XY.
    let mut m = json!({"programma": "Open Infra", "formaat": FORMAT, "versie": FORMAT_VERSION, "crs": crs, "lagen": layers, "punt_z_optioneel": true});
    if !styles.linetypes.is_empty() {
        let linetypes: serde_json::Map<String, serde_json::Value> = styles
            .linetypes
            .iter()
            .map(|(name, d)| (name.clone(), json!({"omschrijving": d.description, "patroon": d.pattern, "vereenvoudigd": d.simplified})))
            .collect();
        m["lijntypen"] = serde_json::Value::Object(linetypes);
    }
    if columns.values().any(|c| !c.is_empty()) {
        m["kolommen"] = json!(columns);
    }
    m
}

/// A colour as text: an ACI number, `#rrggbb` or `dublok`; `None` for ByLayer.
pub(crate) fn color_text(c: &Color) -> Option<String> {
    match c {
        Color::Index(n) => Some(n.to_string()),
        Color::Rgb { r, g, b } => Some(format!("#{r:02x}{g:02x}{b:02x}")),
        Color::ByBlock => Some("dublok".into()),
        _ => None,
    }
}

/// The colour [`color_text`] wrote.
pub(crate) fn color_from_text(s: &str) -> Option<Color> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("dublok") {
        return Some(Color::ByBlock);
    }
    if let Some(h) = s.strip_prefix('#') {
        let v = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok());
        return Some(Color::Rgb { r: v(0)?, g: v(2)?, b: v(4)? });
    }
    s.parse::<u8>().ok().filter(|n| *n > 0).map(Color::Index)
}

/// What a drawing export adds to an element: the text height and angle as
/// public fields in `props`, and into `extra` (the [`CAD_EXTRA`] field) the
/// style other than ByLayer and the exact shape (`vorm`).
fn cad_fields(e: &EntityType, site: &Site, f: f64, props: &mut BTreeMap<String, String>, extra: &mut serde_json::Map<String, serde_json::Value>) {
    let c = e.common();
    if let Some(color) = color_text(&c.color) {
        extra.insert("kleur".into(), json!(color));
    }
    if !c.linetype.is_empty() && !c.linetype.eq_ignore_ascii_case("ByLayer") {
        extra.insert("lijntype".into(), json!(c.linetype));
    }
    match c.line_weight {
        LineWeight::Value(v) => {
            extra.insert("lijndikte".into(), json!(v));
        }
        LineWeight::ByBlock => {
            extra.insert("lijndikte".into(), json!("dublok"));
        }
        LineWeight::Default => {
            extra.insert("lijndikte".into(), json!("standaard"));
        }
        _ => {}
    }
    if (c.linetype_scale - 1.0).abs() > 1e-12 && c.linetype_scale > 0.0 {
        extra.insert("lijntypeschaal".into(), json!(c.linetype_scale));
    }
    // Points in the project CRS (m), heights and lengths in metres.
    let at = |x: f64, y: f64, z: f64| -> serde_json::Value {
        let q = site.from_drawing([x, y], f);
        json!([q[0], q[1], z / f])
    };
    // A polyline vertex: x, y and bulge, then its widths (m) when it has them.
    let vertex = |x: f64, y: f64, bulge: f64, widths: (f64, f64)| -> serde_json::Value {
        let q = site.from_drawing([x, y], f);
        if widths == (0.0, 0.0) {
            json!([q[0], q[1], bulge])
        } else {
            json!([q[0], q[1], bulge, widths.0 / f, widths.1 / f])
        }
    };
    let deg = |a: f64| a.to_degrees();
    let shape = match e {
        EntityType::Arc(a) => Some(json!({"middelpunt": at(a.center.x, a.center.y, a.center.z), "straal": a.radius / f, "start": deg(a.start_angle), "eind": deg(a.end_angle)})),
        EntityType::Circle(c) => Some(json!({"middelpunt": at(c.center.x, c.center.y, c.center.z), "straal": c.radius / f})),
        EntityType::Ellipse(el) => Some(json!({
            "middelpunt": at(el.center.x, el.center.y, el.center.z),
            "as": [el.major_axis.x / f, el.major_axis.y / f, el.major_axis.z / f],
            "verhouding": el.minor_axis_ratio,
            "start": deg(el.start_parameter),
            "eind": deg(el.end_parameter),
        })),
        // With bulges or widths: the vertices themselves, not arc points.
        EntityType::LwPolyline(p) if p.constant_width != 0.0 || p.vertices.iter().any(|v| v.bulge != 0.0 || v.start_width != 0.0 || v.end_width != 0.0) => {
            let mut v = json!({
                "punten": p.vertices.iter().map(|v| vertex(v.location.x, v.location.y, v.bulge, (v.start_width, v.end_width))).collect::<Vec<_>>(),
                "hoogte": p.elevation / f,
                "gesloten": p.is_closed,
            });
            if p.constant_width != 0.0 {
                v["breedte"] = json!(p.constant_width / f);
            }
            Some(v)
        }
        EntityType::Polyline2D(p) => {
            // A vertex without widths of its own takes the polyline's.
            let widths = |v: &ocs_plugin_api::host::codec::entities::Vertex2D| if v.start_width == 0.0 && v.end_width == 0.0 { (p.start_width, p.end_width) } else { (v.start_width, v.end_width) };
            p.vertices.iter().any(|v| v.bulge != 0.0 || widths(v) != (0.0, 0.0)).then(|| {
                json!({
                    "punten": p.vertices.iter().map(|v| vertex(v.location.x, v.location.y, v.bulge, widths(v))).collect::<Vec<_>>(),
                    "hoogte": p.vertices.first().map(|v| v.location.z / f).unwrap_or(0.0),
                    "gesloten": p.flags.is_closed(),
                })
            })
        }
        EntityType::Polyline3D(_) => Some(json!({"3d": true})),
        EntityType::Text(t) => {
            props.insert("teksthoogte".into(), (t.height / f).to_string());
            props.insert("teksthoek".into(), deg(t.rotation).to_string());
            let mut v = json!({"uitlijning": [t.horizontal_alignment, t.vertical_alignment]});
            if let Some(p) = t.alignment_point {
                v["uitlijnpunt"] = at(p.x, p.y, p.z);
                // From the insertion point (m), so it moves with it when the
                // point is moved elsewhere.
                let d = p - t.insertion_point;
                v["uitlijnverschil"] = json!([d.x / f, d.y / f, d.z / f]);
            }
            if (t.width_factor - 1.0).abs() > 1e-12 {
                v["breedtefactor"] = json!(t.width_factor);
            }
            if t.oblique_angle != 0.0 {
                v["schuin"] = json!(deg(t.oblique_angle));
            }
            if !t.style.is_empty() && !t.style.eq_ignore_ascii_case("Standard") {
                v["stijl"] = json!(t.style);
            }
            Some(v)
        }
        EntityType::MText(t) => {
            props.insert("teksthoogte".into(), (t.height / f).to_string());
            props.insert("teksthoek".into(), deg(t.rotation).to_string());
            let mut v = json!({"mtekst": true, "breedte": t.rectangle_width / f, "aanhechting": t.attachment_point as i16});
            if (t.line_spacing_factor - 1.0).abs() > 1e-12 {
                v["regelafstand"] = json!(t.line_spacing_factor);
            }
            if t.background_fill_flags != 0 {
                v["achtergrond"] = json!({"vlaggen": t.background_fill_flags, "schaal": t.background_scale, "kleur": color_text(&t.background_color), "transparantie": t.background_transparency});
            }
            if !t.style.is_empty() && !t.style.eq_ignore_ascii_case("Standard") {
                v["stijl"] = json!(t.style);
            }
            Some(v)
        }
        EntityType::Insert(i) => {
            let scale = [i.x_scale(), i.y_scale(), i.z_scale()];
            if crate::civiel::landmeten::survey_block_shape(&i.block_name).is_some() {
                // A survey symbol is drawn in paper millimetres, whatever the
                // drawing units: its scale per metre comes back in others.
                Some(json!({"schaal": scale, "hoek": deg(i.rotation), "schaal_per_meter": scale.map(|s| s / f)}))
            } else {
                (scale != [1.0, 1.0, 1.0] || i.rotation != 0.0).then(|| json!({"schaal": scale, "hoek": deg(i.rotation)}))
            }
        }
        EntityType::Hatch(h) => {
            let mut v = if h.is_solid {
                json!({"massief": true})
            } else {
                json!({
                    "patroon": h.pattern.name,
                    "soort": h.pattern_type,
                    "schaal": h.pattern_scale,
                    "hoek": deg(h.pattern_angle),
                    "lijnen": h.pattern.lines.iter().map(|l| json!({
                        "hoek": deg(l.angle),
                        "basis": site.from_drawing([l.base_point.x, l.base_point.y], f),
                        "verschuiving": [l.offset.x / f, l.offset.y / f],
                        "streepjes": l.dash_lengths.iter().map(|d| d / f).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            };
            // How islands are filled, and a crossed pattern: the defaults
            // (normal, single) are left out.
            if h.style != HatchStyleType::Normal {
                v["stijl"] = json!(h.style);
            }
            if h.is_double {
                v["dubbel"] = json!(true);
            }
            Some(v)
        }
        _ => None,
    };
    if let Some(v) = shape {
        extra.insert("vorm".into(), v);
    }
}

/// Points of a polyline with bulges, the arcs in steps of at most 5°.
pub(crate) fn bulged(pts: &[([f64; 3], f64)], closed: bool) -> Vec<P3> {
    let n = pts.len();
    let mut out = Vec::new();
    if n == 0 {
        return out;
    }
    let segs = if closed { n } else { n - 1 };
    for i in 0..segs {
        let (a, bulge) = pts[i];
        let b = pts[(i + 1) % n].0;
        out.push(a);
        if bulge.abs() > 1e-12 {
            let theta = 4.0 * bulge.atan();
            let chord = (b[0] - a[0]).hypot(b[1] - a[1]);
            if chord > 0.0 {
                let r = chord / (2.0 * (theta / 2.0).sin());
                // Centre left of the chord for a positive bulge.
                let (mx, my) = ((a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0);
                let d = (r * r - chord * chord / 4.0).max(0.0).sqrt() * if theta.abs() > PI { -1.0 } else { 1.0 };
                let (ux, uy) = ((b[0] - a[0]) / chord, (b[1] - a[1]) / chord);
                let s = theta.signum();
                let c = [mx - uy * d * s, my + ux * d * s];
                let a0 = (a[1] - c[1]).atan2(a[0] - c[0]);
                let steps = ((theta.abs() / (PI / 36.0)).ceil() as usize).max(2);
                for k in 1..steps {
                    let t = a0 + theta * k as f64 / steps as f64;
                    let z = a[2] + (b[2] - a[2]) * k as f64 / steps as f64;
                    out.push([c[0] + r.abs() * t.cos(), c[1] + r.abs() * t.sin(), z]);
                }
            }
        }
    }
    out.push(if closed { pts[0].0 } else { pts[n - 1].0 });
    out
}

pub(crate) fn arc_points(c: P3, r: f64, start: f64, end: f64) -> Vec<P3> {
    let mut sweep = end - start;
    if sweep <= 0.0 {
        sweep += 2.0 * PI;
    }
    let steps = ((sweep / (PI / 36.0)).ceil() as usize).max(2);
    (0..=steps).map(|k| {
        let t = start + sweep * k as f64 / steps as f64;
        [c[0] + r * t.cos(), c[1] + r * t.sin(), c[2]]
    }).collect()
}

pub(crate) fn hatch_rings(h: &ocs_plugin_api::host::codec::entities::Hatch) -> Vec<Vec<P3>> {
    let z = h.elevation;
    let mut rings: Vec<(Vec<P3>, bool)> = Vec::new();
    for path in &h.paths {
        let mut pts: Vec<P3> = Vec::new();
        for edge in &path.edges {
            match edge {
                BoundaryEdge::Polyline(p) => {
                    let v: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.x, v.y, z], v.z)).collect();
                    pts.extend(bulged(&v, p.is_closed));
                }
                BoundaryEdge::Line(l) => {
                    pts.push([l.start.x, l.start.y, z]);
                    pts.push([l.end.x, l.end.y, z]);
                }
                BoundaryEdge::CircularArc(a) => {
                    let (s, e) = if a.counter_clockwise { (a.start_angle, a.end_angle) } else { (-a.start_angle, -a.end_angle) };
                    pts.extend(arc_points([a.center.x, a.center.y, z], a.radius, s.min(e), s.max(e)));
                }
                BoundaryEdge::EllipticArc(e) => pts.push([e.center.x, e.center.y, z]),
                BoundaryEdge::Spline(s) => {
                    if s.fit_points.len() >= 2 {
                        pts.extend(s.fit_points.iter().map(|p| [p.x, p.y, z]));
                    } else {
                        pts.extend(s.control_points.iter().map(|p| [p.x, p.y, z]));
                    }
                }
            }
        }
        pts.dedup();
        if pts.len() >= 3 {
            if pts.first() != pts.last() {
                pts.push(pts[0]);
            }
            rings.push((pts, path.flags.is_external() || path.flags.is_outermost()));
        }
    }
    // The outer ring first (flagged, else the largest).
    let area = |r: &[P3]| r.windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>().abs() / 2.0;
    let outer = rings.iter().position(|r| r.1).or_else(|| (0..rings.len()).max_by(|&a, &b| area(&rings[a].0).total_cmp(&area(&rings[b].0))));
    match outer {
        Some(i) => {
            let first = rings.remove(i).0;
            std::iter::once(first).chain(rings.into_iter().map(|r| r.0)).collect()
        }
        None => Vec::new(),
    }
}

/// Edge ends of a hatch boundary closer than this (drawing units) meet.
const JOIN: f64 = 1e-6;

fn has_elliptic_edge(h: &Hatch) -> bool {
    h.paths.iter().flat_map(|p| &p.edges).any(|e| matches!(e, BoundaryEdge::EllipticArc(_)))
}

/// The outline of a hatch with elliptic edges, in world coordinates, where
/// it can be checked: one boundary path of elliptic arcs and lines that
/// join end to end and close, giving a ring that does not cross itself and
/// has an area in plan. Otherwise why not.
fn elliptic_hatch(h: &Hatch) -> Result<Vec<P3>, &'static str> {
    let [path] = h.paths.as_slice() else {
        return Err(tr("meer dan één grens", "more than one boundary"));
    };
    let z = h.elevation;
    let same = |a: &P3, b: &P3| (a[0] - b[0]).abs() <= JOIN && (a[1] - b[1]).abs() <= JOIN;
    let mut ring: Vec<P3> = Vec::new();
    for edge in &path.edges {
        let piece = match edge {
            BoundaryEdge::Line(l) => vec![[l.start.x, l.start.y, z], [l.end.x, l.end.y, z]],
            BoundaryEdge::EllipticArc(e) => {
                // A clockwise edge stores mirrored parameters: it runs from
                // -start down to -end, as the codec's own explode reads it.
                let sweep = ccw_sweep(e.start_angle, e.end_angle);
                let (start, sweep) = if e.counter_clockwise { (e.start_angle, sweep) } else { (-e.start_angle, -sweep) };
                ellipse_points([e.center.x, e.center.y, z], [e.major_axis_endpoint.x, e.major_axis_endpoint.y], e.minor_axis_ratio, start, sweep)
            }
            _ => return Err(tr("ellips met andere randen dan lijnen", "ellipse with edges other than lines")),
        };
        match ring.last() {
            None => ring.extend(piece),
            Some(end) if same(end, &piece[0]) => ring.extend(&piece[1..]),
            Some(_) => return Err(tr("randen sluiten niet op elkaar aan", "edges do not join")),
        }
    }
    let n = ring.len();
    if n < 4 || !same(&ring[0], &ring[n - 1]) {
        return Err(tr("grens niet gesloten", "boundary not closed"));
    }
    ring[n - 1] = ring[0];
    let ring = to_world(h.normal, ring);
    let plan = ring.windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>().abs() / 2.0;
    if plan <= JOIN * JOIN {
        return Err(tr("geen oppervlak in bovenaanzicht", "no area in plan"));
    }
    if crosses_itself(&ring) {
        return Err(tr("grens snijdt zichzelf", "boundary crosses itself"));
    }
    Ok(ring)
}

/// Whether two edges of closed ring `r` that are not neighbours cross.
fn crosses_itself(r: &[P3]) -> bool {
    let side = |a: &P3, b: &P3, c: &P3| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let n = r.len() - 1;
    (0..n).any(|i| {
        (i + 2..n).filter(|&j| !(i == 0 && j == n - 1)).any(|j| {
            let (a, b, c, d) = (&r[i], &r[i + 1], &r[j], &r[j + 1]);
            side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
        })
    })
}

/// The counter-clockwise sweep from `start` to `end`: a full turn when they meet.
fn ccw_sweep(start: f64, end: f64) -> f64 {
    let sweep = end - start;
    if sweep <= 0.0 { sweep + 2.0 * PI } else { sweep }
}

/// Points of an ellipse (centre, major axis endpoint relative to it, minor to
/// major ratio) from parameter `start` over `sweep` (negative: clockwise),
/// in steps of at most 5°.
fn ellipse_points(c: P3, major: [f64; 2], ratio: f64, start: f64, sweep: f64) -> Vec<P3> {
    let minor = [-major[1] * ratio, major[0] * ratio];
    let steps = ((sweep.abs() / (PI / 36.0)).ceil() as usize).max(2);
    (0..=steps).map(|k| {
        let t = start + sweep * k as f64 / steps as f64;
        let (cos, sin) = (t.cos(), t.sin());
        [c[0] + major[0] * cos + minor[0] * sin, c[1] + major[1] * cos + minor[1] * sin, c[2]]
    }).collect()
}

/// Points in the object coordinates (OCS) of a planar element with extrusion
/// `normal`, in world coordinates.
fn to_world(normal: Vector3, pts: Vec<P3>) -> Vec<P3> {
    let m = Matrix3::arbitrary_axis(normal);
    pts.into_iter().map(|p| {
        let w = m * Vector3::new(p[0], p[1], p[2]);
        [w.x, w.y, w.z]
    }).collect()
}

/// The geometry of one element in drawing units, or `None` for what has no
/// place in geodata (dimensions, viewports, meshes, …).
fn geometry(e: &EntityType, units_per_metre: f64) -> Option<Geom> {
    let line_or_area = |pts: Vec<P3>, closed: bool| -> Option<Geom> {
        if pts.len() < 2 {
            return None;
        }
        if closed && pts.len() >= 4 {
            let mut ring = pts;
            if ring.first() != ring.last() {
                ring.push(ring[0]);
            }
            Some(Geom::Polygon(vec![ring]))
        } else {
            Some(Geom::Line(pts))
        }
    };
    match e {
        EntityType::Point(_) => {
            let p = crate::object_data::DrawingPoint::read(e)?;
            Some(Geom::point(p.xy, p.height_drawing(units_per_metre)))
        }
        EntityType::Line(l) => Some(Geom::Line(vec![[l.start.x, l.start.y, l.start.z], [l.end.x, l.end.y, l.end.z]])),
        EntityType::LwPolyline(p) => {
            let v: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y, p.elevation], v.bulge)).collect();
            line_or_area(bulged(&v, p.is_closed), p.is_closed)
        }
        EntityType::Polyline2D(p) => {
            let v: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y, v.location.z], v.bulge)).collect();
            line_or_area(bulged(&v, p.flags.is_closed()), p.flags.is_closed())
        }
        EntityType::Polyline3D(p) => {
            let mut v: Vec<P3> = p.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z]).collect();
            if p.flags.closed && !v.is_empty() {
                v.push(v[0]);
            }
            line_or_area(v, p.flags.closed)
        }
        EntityType::Arc(a) => Some(Geom::Line(arc_points([a.center.x, a.center.y, a.center.z], a.radius, a.start_angle, a.end_angle))),
        EntityType::Circle(c) => line_or_area(arc_points([c.center.x, c.center.y, c.center.z], c.radius, 0.0, 2.0 * PI), true),
        EntityType::Ellipse(el) => {
            let (a, ratio) = (el.major_axis.x.hypot(el.major_axis.y), el.minor_axis_ratio);
            let rot = el.major_axis.y.atan2(el.major_axis.x);
            let mut sweep = el.end_parameter - el.start_parameter;
            if sweep <= 0.0 {
                sweep += 2.0 * PI;
            }
            let steps = ((sweep / (PI / 36.0)).ceil() as usize).max(2);
            let pts: Vec<P3> = (0..=steps).map(|k| {
                let t = el.start_parameter + sweep * k as f64 / steps as f64;
                let (x, y) = (a * t.cos(), a * ratio * t.sin());
                [el.center.x + x * rot.cos() - y * rot.sin(), el.center.y + x * rot.sin() + y * rot.cos(), el.center.z]
            }).collect();
            line_or_area(pts, (sweep - 2.0 * PI).abs() < 1e-6)
        }
        EntityType::Spline(s) => {
            let src = if s.fit_points.len() >= 2 { &s.fit_points } else { &s.control_points };
            line_or_area(src.iter().map(|p| [p.x, p.y, p.z]).collect(), false)
        }
        EntityType::Hatch(h) => {
            let rings = hatch_rings(h);
            (!rings.is_empty()).then_some(Geom::Polygon(rings))
        }
        EntityType::Solid(s) => {
            let c = [s.first_corner, s.second_corner, s.fourth_corner, s.third_corner, s.first_corner];
            Some(Geom::Polygon(vec![c.iter().map(|p| [p.x, p.y, p.z]).collect()]))
        }
        EntityType::Insert(i) => Some(Geom::Point([i.insert_point.x, i.insert_point.y, i.insert_point.z])),
        EntityType::Text(t) => Some(Geom::Point([t.insertion_point.x, t.insertion_point.y, t.insertion_point.z])),
        EntityType::MText(t) => Some(Geom::Point([t.insertion_point.x, t.insertion_point.y, t.insertion_point.z])),
        _ => None,
    }
}

fn kind_name(e: &EntityType) -> &'static str {
    match e {
        EntityType::Point(_) => "punt",
        EntityType::Line(_) => "lijn",
        EntityType::LwPolyline(_) | EntityType::Polyline2D(_) | EntityType::Polyline3D(_) => "polylijn",
        EntityType::Arc(_) => "boog",
        EntityType::Circle(_) => "cirkel",
        EntityType::Ellipse(_) => "ellips",
        EntityType::Spline(_) => "spline",
        EntityType::Hatch(_) => "arcering",
        EntityType::Solid(_) => "vlak",
        EntityType::Insert(_) => "symbool",
        EntityType::Text(_) | EntityType::MText(_) => "tekst",
        _ => "overig",
    }
}

/// The elements of the model space as features in the project CRS (x, y)
/// with heights in metres. A hatch is the rings of its boundary paths, an
/// elliptic edge its centre: what the NLCS++ delivery has always delivered.
pub fn features(doc: &CadDocument, site: &Site, unit_factor: f64, opt: &Options) -> Vec<GeoFeature> {
    convert(doc, site, unit_factor, opt, false).0
}

/// What GIS_EXPORT exports and tells the user besides: [`features`], with a
/// hatch with elliptic edges as its outline along the ellipses, or left out
/// when that outline cannot be checked (CAD handle and why); and the handles
/// of exported elements that lie in a profile frame without a profile mark:
/// profile graphics of an older drawing, or not (`profielkader`).
pub struct Report {
    pub features: Vec<GeoFeature>,
    pub hatches_left_out: Vec<(String, &'static str)>,
    pub unmarked_in_frames: Vec<String>,
}

/// [`Report`] for GIS_EXPORT.
pub fn features_reporting(doc: &CadDocument, site: &Site, unit_factor: f64, opt: &Options) -> Report {
    let (features, hatches_left_out, unmarked_in_frames) = convert(doc, site, unit_factor, opt, true);
    Report { features, hatches_left_out, unmarked_in_frames }
}

fn convert(doc: &CadDocument, site: &Site, unit_factor: f64, opt: &Options, elliptic: bool) -> (Vec<GeoFeature>, Vec<(String, &'static str)>, Vec<String>) {
    let f = unit_factor.max(1e-9);
    let filter = opt.layers.as_ref().map(|s| s.to_lowercase());
    let frames = Frames::new(doc.model_space_entities(), |e| geometry(e, f).map(|g| g.bounds()));
    // The draw order set apart from the handles (DRAWORDER, HATCHTOBACK):
    // the sort key of each element so moved.
    let sort_keys: std::collections::HashMap<Handle, u64> = doc
        .objects
        .values()
        .filter_map(|o| match o {
            ocs_plugin_api::host::codec::objects::ObjectType::SortEntitiesTable(t) => Some(t),
            _ => None,
        })
        .flat_map(|t| t.entries().map(|e| (e.entity_handle, e.sort_handle.value())))
        .collect();
    let mut out = Vec::new();
    let mut left_out = Vec::new();
    let mut unmarked = Vec::new();
    for e in doc.model_space_entities() {
        let c = e.common();
        if opt.selection.as_ref().is_some_and(|s| !s.contains(&c.handle)) || crate::compare::is_overlay(e) {
            continue;
        }
        if filter.as_ref().is_some_and(|q| !c.layer.to_lowercase().contains(q.as_str())) {
            continue;
        }
        let nlcs = crate::nlcs::parse_layer(&c.layer).ok();
        let data = crate::object_data::data(e);
        if !opt.annotation && crate::nlcs::is_sheet_entity(&c.layer, &data) {
            continue;
        }
        // What a profile or cross section plots is no object in the world.
        if !opt.annotation && profielkader::is_profile_graphics(e) {
            continue;
        }
        let g = match e {
            // A KLIC detail point is drawn as a marker sized on paper: its centre is the point.
            EntityType::Circle(m) if crate::nlcs::is_klic_detail(&c.layer, &data) => Some(Geom::Point([m.center.x, m.center.y, m.center.z])),
            EntityType::Hatch(h) if elliptic && has_elliptic_edge(h) => match elliptic_hatch(h) {
                Ok(ring) => Some(Geom::Polygon(vec![ring])),
                Err(why) => {
                    left_out.push((format!("{:X}", c.handle.value()), why));
                    None
                }
            },
            _ => geometry(e, f),
        };
        let Some(g) = g else { continue };
        if !opt.annotation && frames.unmarked_in_frame(e, &g.bounds()) {
            unmarked.push(format!("{:X}", c.handle.value()));
        }
        let to = |p: P3| -> P3 {
            let q = site.from_drawing([p[0], p[1]], f);
            [q[0], q[1], p[2] / f]
        };
        let geom = match g {
            Geom::Point2D(p) => Geom::Point2D(site.from_drawing(p, f)),
            Geom::Point(p) => Geom::Point(to(p)),
            Geom::Line(v) => Geom::Line(v.into_iter().map(to).collect()),
            Geom::Polygon(r) => Geom::Polygon(r.into_iter().map(|ring| ring.into_iter().map(to).collect()).collect()),
        };
        let mut props = BTreeMap::new();
        props.insert("laag".into(), c.layer.clone());
        // Our own keys apart from the object data's (a KLIC "type" is the cable kind).
        props.insert("cad_type".into(), kind_name(e).into());
        props.insert("cad_handle".into(), format!("{:X}", c.handle.value()));
        if let Some(p) = &nlcs {
            // Keep in step with NLCS_FIELDS.
            props.insert("nlcs_status".into(), p.status.code().into());
            props.insert("nlcs_discipline".into(), p.discipline.clone());
            props.insert("nlcs_hoofdgroep".into(), p.group.clone());
            props.insert("nlcs_object".into(), p.object.clone());
            props.insert("nlcs_element".into(), p.element.clone());
        }
        match e {
            EntityType::Text(t) => {
                props.insert("tekst".into(), t.value.clone());
            }
            EntityType::MText(t) => {
                props.insert("tekst".into(), t.value.clone());
            }
            EntityType::Insert(i) => {
                props.insert("blok".into(), i.block_name.clone());
            }
            _ => {}
        }
        if !opt.round_trip {
            for (k, v) in data {
                props.entry(k).or_insert(v);
            }
            out.push(GeoFeature { geom, props });
            continue;
        }
        let mut extra = serde_json::Map::new();
        cad_fields(e, site, f, &mut props, &mut extra);
        if let Some(k) = sort_keys.get(&c.handle) {
            extra.insert("volgorde".into(), json!(format!("{k:X}")));
        }
        // Object data named like a field of the export travels apart, so
        // neither overwrites the other.
        let mut apart = serde_json::Map::new();
        for (k, v) in data {
            if props.contains_key(&k) || k == CAD_EXTRA {
                apart.insert(k, json!(v));
            } else {
                props.insert(k, v);
            }
        }
        if !apart.is_empty() {
            extra.insert("attributen".into(), serde_json::Value::Object(apart));
        }
        if !extra.is_empty() {
            props.insert(CAD_EXTRA.into(), serde_json::Value::Object(extra).to_string());
        }
        out.push(GeoFeature { geom, props });
    }
    (out, left_out, unmarked)
}

/// GeoJSON (RFC 7946: WGS 84 longitude and latitude). Project heights have
/// no known ellipsoidal datum: keep them in an unused height property (metres),
/// with the same nesting/order as the positions, instead of a third ordinate.
/// A point with no measured height has a null project height.
/// `openaec:project_z_property` names that property for the whole collection;
/// `openinfra` marks the file as an Open Infra export (see [`FORMAT`]).
///
/// Longitude and latitude are rounded to 8 decimals (about a millimetre).
/// So that elements that met still meet when they come back, the [`CAD_EXTRA`]
/// of every drawing element (one with a `cad_type`) also has its positions in
/// the project CRS at full precision, as `xy` (nested as the coordinates),
/// and the [`geometry_check`] of the geometry written, as `xy_controle`.
pub fn geojson(feats: &[GeoFeature], site: &Site, styles: &Styles) -> Result<String, String> {
    crs::ensure(&site.crs)?;
    let t = Transformer::new(&site.crs, "EPSG:4326")?;
    let lon_lat = |p: [f64; 2]| -> Result<serde_json::Value, String> {
        let q = t.apply(p)?;
        let r = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        Ok(serde_json::json!([r(q[0], 8), r(q[1], 8)]))
    };
    let ll = |p: &P3| lon_lat([p[0], p[1]]);
    let z = |p: &P3| -> Result<serde_json::Value, String> {
        serde_json::Number::from_f64(p[2]).map(serde_json::Value::Number)
            .ok_or_else(|| "GeoJSON: project height is not finite".to_string())
    };
    // Imported exports keep earlier height attributes as object data. Pick
    // one free name for the entire file, preserving every existing attribute.
    let mut height_property = "openaec:project_z".to_string();
    let mut suffix = 1;
    while feats.iter().any(|f| f.props.contains_key(&height_property)) {
        height_property = format!("openaec:project_z_{suffix}");
        suffix += 1;
    }
    let mut list = Vec::with_capacity(feats.len());
    for f in feats {
        let heights = match &f.geom {
            Geom::Point2D(_) => serde_json::Value::Null,
            Geom::Point(p) => z(p)?,
            Geom::Line(v) => serde_json::json!(v.iter().map(&z).collect::<Result<Vec<_>, _>>()?),
            Geom::Polygon(r) => serde_json::json!(r.iter().map(|ring| ring.iter().map(&z).collect::<Result<Vec<_>, _>>()).collect::<Result<Vec<_>, _>>()?),
        };
        let geometry = match &f.geom {
            Geom::Point2D(p) => serde_json::json!({"type": "Point", "coordinates": lon_lat(*p)?}),
            Geom::Point(p) => serde_json::json!({"type": "Point", "coordinates": ll(p)?}),
            Geom::Line(v) => serde_json::json!({"type": "LineString", "coordinates": v.iter().map(&ll).collect::<Result<Vec<_>, _>>()?}),
            Geom::Polygon(r) => serde_json::json!({"type": "Polygon", "coordinates": r.iter().map(|ring| ring.iter().map(&ll).collect::<Result<Vec<_>, _>>()).collect::<Result<Vec<_>, _>>()?}),
        };
        let survey = f.props.get(crate::survey::KIND).is_some_and(|s| s == "survey");
        let mut properties: serde_json::Map<String, serde_json::Value> = f.props.iter()
            .map(|(k, v)| {
                let value = if survey && k.starts_with(crate::survey::FIELD) {
                    serde_json::from_str(v).unwrap_or_else(|_| json!(v))
                } else {
                    json!(v)
                };
                (k.clone(), value)
            }).collect();
        properties.insert(height_property.clone(), heights);
        if f.props.contains_key("cad_type") {
            let extra = match f.props.get(CAD_EXTRA) {
                Some(t) => serde_json::from_str::<serde_json::Value>(t).ok().filter(serde_json::Value::is_object),
                None => Some(json!({})),
            };
            if let Some(mut extra) = extra {
                let xy = |p: &P3| json!([p[0], p[1]]);
                extra["xy_controle"] = json!(geometry_check(&geometry));
                extra["xy"] = match &f.geom {
                    Geom::Point2D(p) => json!(p),
                    Geom::Point(p) => xy(p),
                    Geom::Line(v) => json!(v.iter().map(xy).collect::<Vec<_>>()),
                    Geom::Polygon(r) => json!(r.iter().map(|ring| ring.iter().map(xy).collect::<Vec<_>>()).collect::<Vec<_>>()),
                };
                properties.insert(CAD_EXTRA.into(), serde_json::Value::String(extra.to_string()));
            }
        }
        list.push(serde_json::json!({"type": "Feature", "geometry": geometry, "properties": properties}));
    }
    serde_json::to_string_pretty(&serde_json::json!({
        "type": "FeatureCollection",
        "name": "Open Infra",
        "openinfra": marker(&site.crs, styles, &BTreeMap::new()),
        "openaec:project_z_property": height_property,
        "features": list,
    }))
    .map_err(|e| e.to_string())
}

/// WKB (little endian, ISO Z where present) of a geometry.
fn wkb(g: &Geom) -> Vec<u8> {
    let mut b = vec![1u8];
    let pt = |b: &mut Vec<u8>, p: &[f64]| {
        for v in p {
            b.extend_from_slice(&v.to_le_bytes());
        }
    };
    match g {
        Geom::Point2D(p) => {
            b.extend_from_slice(&1u32.to_le_bytes());
            pt(&mut b, p);
        }
        Geom::Point(p) => {
            b.extend_from_slice(&1001u32.to_le_bytes());
            pt(&mut b, p);
        }
        Geom::Line(v) => {
            b.extend_from_slice(&1002u32.to_le_bytes());
            b.extend_from_slice(&(v.len() as u32).to_le_bytes());
            v.iter().for_each(|p| pt(&mut b, p));
        }
        Geom::Polygon(r) => {
            b.extend_from_slice(&1003u32.to_le_bytes());
            b.extend_from_slice(&(r.len() as u32).to_le_bytes());
            for ring in r {
                b.extend_from_slice(&(ring.len() as u32).to_le_bytes());
                ring.iter().for_each(|p| pt(&mut b, p));
            }
        }
    }
    b
}

/// A GeoPackage geometry blob: `GP`, version 0, little endian without an envelope, srs id, WKB.
fn gpkg_blob(g: &Geom, srs: i32) -> Vec<u8> {
    let mut b = vec![b'G', b'P', 0, 0b0000_0001];
    b.extend_from_slice(&srs.to_le_bytes());
    b.extend(wkb(g));
    b
}

/// A column name SQLite and QGIS accept: lowercase letters, digits, underscores.
fn column(k: &str) -> String {
    let c: String = k.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if c.chars().next().is_some_and(|c| c.is_ascii_digit()) || c.is_empty() { format!("a_{c}") } else { c }
}

/// A GeoPackage in the project CRS: tables `punten`, `lijnen` and `vlakken`
/// (only those with features), each with all attribute keys as text columns,
/// and the Open Infra marker as GeoPackage metadata. The [`CAD_EXTRA`] of
/// every drawing element (one with a `cad_type`) also has the
/// [`shape_check`] of its geometry, as `xy_controle`. An existing file is
/// replaced.
pub fn geopackage(feats: &[GeoFeature], site: &Site, path: &Path, styles: &Styles) -> Result<(), String> {
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let checked: Vec<GeoFeature> = feats
        .iter()
        .map(|f| {
            let mut f = f.clone();
            if f.props.contains_key("cad_type") {
                let extra = match f.props.get(CAD_EXTRA) {
                    Some(t) => serde_json::from_str::<serde_json::Value>(t).ok().filter(serde_json::Value::is_object),
                    None => Some(json!({})),
                };
                if let Some(mut extra) = extra {
                    extra["xy_controle"] = json!(shape_check(&f.geom));
                    f.props.insert(CAD_EXTRA.into(), extra.to_string());
                }
            }
            f
        })
        .collect();
    let feats = &checked[..];
    let epsg: i32 = site.crs.trim_start_matches("EPSG:").parse().map_err(|_| format!("{} {}", tr("geen EPSG-code:", "not an EPSG code:"), site.crs))?;
    let tmp = path.with_extension("gpkg.tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let db = rusqlite::Connection::open(&tmp).map_err(err)?;
        db.execute_batch(
            "PRAGMA application_id = 1196444487; PRAGMA user_version = 10300;
             CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT NOT NULL, srs_id INTEGER PRIMARY KEY, organization TEXT NOT NULL, organization_coordsys_id INTEGER NOT NULL, definition TEXT NOT NULL, description TEXT);
             CREATE TABLE gpkg_contents (table_name TEXT NOT NULL PRIMARY KEY, data_type TEXT NOT NULL, identifier TEXT UNIQUE, description TEXT DEFAULT '', last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
             CREATE TABLE gpkg_geometry_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, z TINYINT NOT NULL, m TINYINT NOT NULL, CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name));
             INSERT INTO gpkg_spatial_ref_sys VALUES ('Undefined cartesian SRS', -1, 'NONE', -1, 'undefined', NULL);
             INSERT INTO gpkg_spatial_ref_sys VALUES ('Undefined geographic SRS', 0, 'NONE', 0, 'undefined', NULL);
             INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84 geodetic', 4326, 'EPSG', 4326, 'GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]', NULL);",
        )
        .map_err(err)?;
        if epsg != 4326 {
            let name = crs::builtin_list().into_iter().find(|i| i.code == site.crs).map(|i| i.name).unwrap_or_else(|| site.crs.clone());
            db.execute("INSERT INTO gpkg_spatial_ref_sys VALUES (?1, ?2, 'EPSG', ?2, 'undefined', ?3)", rusqlite::params![name, epsg, "definition by EPSG code"]).map_err(err)?;
        }
        let mut renamed: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (table, kind) in [("punten", "POINT"), ("lijnen", "LINESTRING"), ("vlakken", "POLYGON")] {
            let rows: Vec<&GeoFeature> = feats
                .iter()
                .filter(|f| matches!((&f.geom, kind), (Geom::Point(_) | Geom::Point2D(_), "POINT") | (Geom::Line(_), "LINESTRING") | (Geom::Polygon(_), "POLYGON")))
                .collect();
            if rows.is_empty() {
                continue;
            }
            let keys: BTreeSet<String> = rows.iter().flat_map(|f| f.props.keys().cloned()).collect();
            // Each key its own column: one that would clash gets a number.
            let cols: Vec<(String, String)> = {
                let mut seen: BTreeSet<String> = ["fid".to_string(), "geom".to_string()].into();
                keys.iter().map(|k| {
                    let base = column(k);
                    let c = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base}_{i}") }).find(|c| !seen.contains(c)).unwrap();
                    seen.insert(c.clone());
                    (k.clone(), c)
                }).collect()
            };
            renamed.insert(table.into(), cols.iter().filter(|(k, c)| k != c).map(|(k, c)| (c.clone(), k.clone())).collect());
            let defs: String = cols.iter().map(|(_, c)| format!(", \"{c}\" TEXT")).collect();
            db.execute_batch(&format!("CREATE TABLE \"{table}\" (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom {kind}{defs});")).map_err(err)?;
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            {
                let names: String = cols.iter().map(|(_, c)| format!(", \"{c}\"")).collect();
                let marks: String = (0..cols.len()).map(|i| format!(", ?{}", i + 2)).collect();
                let mut st = db.prepare(&format!("INSERT INTO \"{table}\" (geom{names}) VALUES (?1{marks})")).map_err(err)?;
                for f in &rows {
                    let [left, bottom, right, top] = f.geom.bounds();
                    x0 = x0.min(left);
                    y0 = y0.min(bottom);
                    x1 = x1.max(right);
                    y1 = y1.max(top);
                    let mut values: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Blob(gpkg_blob(&f.geom, epsg))];
                    for (k, _) in &cols {
                        values.push(f.props.get(k).map(|v| rusqlite::types::Value::Text(v.clone())).unwrap_or(rusqlite::types::Value::Null));
                    }
                    st.execute(rusqlite::params_from_iter(values)).map_err(err)?;
                }
            }
            db.execute(
                "INSERT INTO gpkg_contents (table_name, data_type, identifier, min_x, min_y, max_x, max_y, srs_id) VALUES (?1, 'features', ?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![table, x0, y0, x1, y1, epsg],
            )
            .map_err(err)?;
            let z = match rows.iter().filter(|f| matches!(f.geom, Geom::Point2D(_))).count() {
                0 => 1,                     // mandatory
                n if n == rows.len() => 0,  // prohibited
                _ => 2,                     // optional
            };
            db.execute("INSERT INTO gpkg_geometry_columns VALUES (?1, 'geom', ?2, ?3, ?4, 0)", rusqlite::params![table, kind, epsg, z]).map_err(err)?;
            db.execute("UPDATE gpkg_contents SET description = ?2 WHERE table_name = ?1", rusqlite::params![table, format!("Open Infra: {} ({FORMAT} {FORMAT_VERSION})", tr("tekening als geodata", "drawing as geodata"))]).map_err(err)?;
        }
        // The marker, by the GeoPackage metadata extension (for the whole file).
        db.execute_batch(
            "CREATE TABLE gpkg_extensions (table_name TEXT, column_name TEXT, extension_name TEXT NOT NULL, definition TEXT NOT NULL, scope TEXT NOT NULL, CONSTRAINT ge_tce UNIQUE (table_name, column_name, extension_name));
             INSERT INTO gpkg_extensions VALUES ('gpkg_metadata', NULL, 'gpkg_metadata', 'http://www.geopackage.org/spec/#extension_metadata', 'read-write');
             INSERT INTO gpkg_extensions VALUES ('gpkg_metadata_reference', NULL, 'gpkg_metadata', 'http://www.geopackage.org/spec/#extension_metadata', 'read-write');
             CREATE TABLE gpkg_metadata (id INTEGER CONSTRAINT m_pk PRIMARY KEY ASC NOT NULL, md_scope TEXT NOT NULL DEFAULT 'dataset', md_standard_uri TEXT NOT NULL, mime_type TEXT NOT NULL DEFAULT 'text/xml', metadata TEXT NOT NULL DEFAULT '');
             CREATE TABLE gpkg_metadata_reference (reference_scope TEXT NOT NULL, table_name TEXT, column_name TEXT, row_id_value INTEGER, timestamp DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), md_file_id INTEGER NOT NULL, md_parent_id INTEGER, CONSTRAINT crmr_mfi_fk FOREIGN KEY (md_file_id) REFERENCES gpkg_metadata(id), CONSTRAINT crmr_mpi_fk FOREIGN KEY (md_parent_id) REFERENCES gpkg_metadata(id));",
        )
        .map_err(err)?;
        db.execute(
            "INSERT INTO gpkg_metadata (id, md_scope, md_standard_uri, mime_type, metadata) VALUES (1, 'dataset', ?1, 'application/json', ?2)",
            rusqlite::params![MARKER_URI, marker(&site.crs, styles, &renamed).to_string()],
        )
        .map_err(err)?;
        db.execute("INSERT INTO gpkg_metadata_reference (reference_scope, md_file_id) VALUES ('geopackage', 1)", []).map_err(err)?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Counts per kind, for messages: (points, lines, areas).
pub fn counts(feats: &[GeoFeature]) -> (usize, usize, usize) {
    feats.iter().fold((0, 0, 0), |(p, l, a), f| match f.geom {
        Geom::Point(_) | Geom::Point2D(_) => (p + 1, l, a),
        Geom::Line(_) => (p, l + 1, a),
        Geom::Polygon(_) => (p, l, a + 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::{Circle, Line, LwPolyline, Vector2, Vector3};

    fn site() -> Site {
        let mut s = Site::default();
        s.crs = "EPSG:28992".into();
        s.set_origin(104885.0, 425330.0);
        s.absolute = false; // the drawing around 0,0
        s.width = 300.0;
        s.height = 200.0;
        s
    }

    fn doc() -> CadDocument {
        let mut doc = CadDocument::new();
        let mut l = Line::from_points(Vector3::new(0.0, 0.0, 1.5), Vector3::new(10.0, 0.0, 1.5));
        l.common.layer = "B-OI-KL-ET_LS-G".into();
        l.common.extended_data.add_record(crate::bridge::object_data([("netbeheerder", "Stedin".to_string()), ("spanning", "0,4 kV".to_string())]));
        let _ = doc.add_entity(EntityType::Line(l));
        let mut p = LwPolyline::new();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)] {
            p.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        p.is_closed = true;
        p.common.layer = "N-WE-VH-GESLOTENVERHARDING_ASFALT-A".into();
        let _ = doc.add_entity(EntityType::LwPolyline(p));
        let mut half = LwPolyline::new();
        half.add_point_with_bulge(Vector2::new(0.0, 20.0), 1.0);
        half.add_point_with_bulge(Vector2::new(10.0, 20.0), 0.0);
        half.common.layer = "RANDOM".into();
        let _ = doc.add_entity(EntityType::LwPolyline(half));
        let mut frame = Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0));
        frame.common.layer = "B-AL-ZZ-KADER-G".into();
        let _ = doc.add_entity(EntityType::Line(frame));
        // The plug-in's own sheet layers carry AL or ZZ as main group.
        for (i, layer) in ["B-XX-AL-PROFIELBALK-G", "B-XX-AL-TEKENBLAD_TITELBLOK-T", "B-XX-AL-LEGENDA-T", "B-XX-AL-COORDINAATPUNT-G", "B-XX-AL-VERWIJZING_DOORSNEDE-G", "B-XX-AL-ORIENTATIE-S", "N-XX-ZZ-NAP-G"].into_iter().enumerate() {
            let mut l = Line::from_points(Vector3::new(0.0, i as f64, 0.0), Vector3::new(1.0, i as f64, 0.0));
            l.common.layer = layer.into();
            let _ = doc.add_entity(EntityType::Line(l));
        }
        doc
    }

    /// Without `round_trip` (NLCS++) the features carry what they did
    /// before the drawing export learnt to come back: no CAD fields.
    #[test]
    fn only_a_drawing_export_carries_cad_fields() {
        let s = site();
        let mut d = doc();
        let mut t = ocs_plugin_api::host::codec::entities::Text::with_value("A", Vector3::new(1.0, 1.0, 0.0)).with_height(2.0);
        t.common.layer = "N-WE-VH-GESLOTENVERHARDING_ASFALT-T".into();
        t.common.color = Color::Index(1);
        let _ = d.add_entity(EntityType::Text(t));
        let plain = features(&d, &s, 1.0, &Options::default());
        assert!(plain.iter().all(|f| !f.props.contains_key(CAD_EXTRA) && !f.props.contains_key("teksthoogte")), "{plain:?}");
        let full = features(&d, &s, 1.0, &Options { round_trip: true, ..Default::default() });
        let text = full.iter().find(|f| f.props.get("cad_type").map(String::as_str) == Some("tekst")).unwrap();
        assert_eq!(text.props["teksthoogte"], "2");
        let extra: serde_json::Value = serde_json::from_str(&text.props[CAD_EXTRA]).unwrap();
        assert_eq!(extra["kleur"], "1");
    }

    /// Object data named like the export's fields travels apart from them:
    /// neither overwrites the other.
    #[test]
    fn object_data_named_like_an_export_field_is_kept_apart() {
        let s = site();
        let mut d = CadDocument::new();
        let mut l = Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0));
        l.common.layer = "MIJN-LAAG".into();
        l.common.color = Color::Index(2);
        l.common.extended_data.add_record(crate::bridge::object_data([("laag", "eigen".to_string()), ("cad_kleur", "rood".to_string()), (CAD_EXTRA, "x".to_string())]));
        let _ = d.add_entity(EntityType::Line(l));
        let f = &features(&d, &s, 1.0, &Options { round_trip: true, ..Default::default() })[0];
        assert_eq!(f.props["laag"], "MIJN-LAAG");
        assert_eq!(f.props["cad_kleur"], "rood", "not the colour of the element");
        let extra: serde_json::Value = serde_json::from_str(&f.props[CAD_EXTRA]).unwrap();
        assert_eq!(extra["kleur"], "2");
        assert_eq!(extra["attributen"], serde_json::json!({"laag": "eigen", "cad_extra": "x"}));
    }

    /// A polyline with widths keeps them, also a straight one.
    #[test]
    fn polyline_widths_travel_in_metres() {
        let s = site();
        let mut d = CadDocument::new();
        let mut p = LwPolyline::new();
        p.add_point_with_bulge(Vector2::new(0.0, 0.0), 0.0);
        p.add_point_with_bulge(Vector2::new(1000.0, 0.0), 0.0);
        p.vertices[0].start_width = 500.0;
        p.vertices[0].end_width = 250.0;
        p.constant_width = 200.0;
        p.common.layer = "W".into();
        let _ = d.add_entity(EntityType::LwPolyline(p));
        let f = &features(&d, &s, 1000.0, &Options { round_trip: true, ..Default::default() })[0];
        let extra: serde_json::Value = serde_json::from_str(&f.props[CAD_EXTRA]).unwrap();
        let shape = &extra["vorm"];
        assert_eq!(shape["breedte"], 0.2);
        assert_eq!((shape["punten"][0][3].as_f64(), shape["punten"][0][4].as_f64()), (Some(0.5), Some(0.25)));
        assert_eq!(shape["punten"][1].as_array().unwrap().len(), 3, "a vertex without widths stays short");
    }

    /// KLIC detail geometry goes into a default export whether the import
    /// wrote it under OI or under XX; sheet linework on the same layer and a
    /// discipline's sheet detail line stay out.
    #[test]
    fn klic_detail_geometry_is_exported_sheet_detail_lines_are_not() {
        let s = site();
        let mut doc = CadDocument::new();
        for (i, layer) in ["B-OI-ZZ-DETAIL1-G", "B-XX-ZZ-DETAIL1-G"].into_iter().enumerate() {
            let y = 20.0 * i as f64;
            let mut p = LwPolyline::new();
            for (x, dy) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)] {
                p.add_point_with_bulge(Vector2::new(x, y + dy), 0.0);
            }
            p.is_closed = true;
            p.common.layer = layer.into();
            p.common.extended_data.add_record(crate::bridge::object_data([("bron", "KLIC".to_string()), ("soort", "extra_detailinfo".to_string())]));
            let _ = doc.add_entity(EntityType::LwPolyline(p));
            let mut sheet = Line::from_points(Vector3::new(20.0, y, 0.0), Vector3::new(30.0, y, 0.0));
            sheet.common.layer = layer.into();
            let _ = doc.add_entity(EntityType::Line(sheet));
        }
        let mut marker = Circle::from_center_radius(Vector3::new(40.0, 0.0, 0.0), 0.6);
        marker.common.layer = "B-XX-ZZ-DETAIL1-G".into();
        marker.common.extended_data.add_record(crate::bridge::object_data([("bron", "KLIC".to_string()), ("soort", "extra_detailinfo".to_string())]));
        let _ = doc.add_entity(EntityType::Circle(marker));
        let mut detail3 = Line::from_points(Vector3::new(0.0, 50.0, 0.0), Vector3::new(10.0, 50.0, 0.0));
        detail3.common.layer = "B-WE-ZZ-DETAIL3-G".into();
        let _ = doc.add_entity(EntityType::Line(detail3));
        let f = features(&doc, &s, 1.0, &Options::default());
        let mut got: Vec<(&str, &str)> = f.iter().map(|g| (g.props["laag"].as_str(), g.props["cad_type"].as_str())).collect();
        got.sort();
        assert_eq!(got, [("B-OI-ZZ-DETAIL1-G", "polylijn"), ("B-XX-ZZ-DETAIL1-G", "cirkel"), ("B-XX-ZZ-DETAIL1-G", "polylijn")]);
        // The detail point's marker is exported as its centre.
        assert!(f.iter().any(|g| matches!(g.geom, Geom::Point(_)) && g.props["cad_type"] == "cirkel"));
        assert_eq!(features(&doc, &s, 1.0, &Options { annotation: true, ..Default::default() }).len(), 6);
    }

    /// A KLIC precaution area with a hole, drawn as an outline per ring and
    /// one hatch of both: a default export holds it once, with its hole.
    #[test]
    fn a_precaution_area_is_exported_once_with_its_hole() {
        let s = site();
        let mut doc = CadDocument::new();
        let rings: Vec<Vec<[f64; 2]>> = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0], [0.0, 0.0]], vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]];
        for r in &rings {
            let mut p = LwPolyline::new();
            for q in &r[..4] {
                p.add_point_with_bulge(Vector2::new(q[0], q[1]), 0.0);
            }
            p.is_closed = true;
            p.common.layer = "B-OI-ZZ-GRENS-G".into();
            let _ = doc.add_entity(EntityType::LwPolyline(p));
        }
        let mut h = EntityType::Hatch(Box::new(crate::plannen::hatch(&rings, true, 1.0)));
        h.common_mut().layer = "B-OI-ZZ-GRENS-A".into();
        let _ = doc.add_entity(h);
        let f = features(&doc, &s, 1.0, &Options::default());
        assert_eq!(f.len(), 1);
        assert!(matches!(&f[0].geom, Geom::Polygon(r) if r.len() == 2), "outer ring and hole");
    }

    #[test]
    fn hatches_bounded_by_elliptic_edges_are_exported_as_areas() {
        // As ezdxf writes them (tests/fixtures/dxf/maak.py).
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dxf/elliptic_hatches.dxf");
        let doc = ocs_plugin_api::host::codec::DxfReader::from_file(path).unwrap().read().unwrap();
        let s = site();
        let Report { features: feats, hatches_left_out: left_out, .. } = features_reporting(&doc, &s, 1.0, &Options::default());
        let area = |layer: &str| {
            let f = feats.iter().find(|f| f.props["laag"] == layer).unwrap_or_else(|| panic!("no area for the hatch on {layer}"));
            let Geom::Polygon(rings) = &f.geom else { panic!("{layer}: {:?}", f.geom) };
            assert_eq!(rings.len(), 1, "{layer}");
            assert!(!crosses_itself(&rings[0]), "{layer}: the ring crosses itself");
            rings[0].windows(2).map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1]).sum::<f64>().abs() / 2.0
        };
        let close = |layer: &str, want: f64| assert!((area(layer) - want).abs() < 0.01 * want, "{layer}: {}, not {want}", area(layer));
        close("ELLIPS", PI * 6.0 * 3.0);
        close("HALF", PI * 4.0 * 2.0 / 2.0);
        close("LOWER", PI * 6.0 * 3.0 / 2.0);
        // On a plane tilted 60°: half as high in plan.
        close("TILTED", PI * 6.0 * 3.0 / 2.0);
        // What cannot be checked stays out and is named by its handle.
        let handle = |layer: &str| doc.model_space_entities().find(|e| e.common().layer == layer).map(|e| format!("{:X}", e.common().handle.value())).unwrap();
        let named: Vec<&str> = left_out.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(named, [handle("DISJUNCT"), handle("VERTICAL")], "{left_out:?}");
        assert!(feats.iter().all(|f| f.props["laag"] != "DISJUNCT" && f.props["laag"] != "VERTICAL"));
        // Written and read back as a GeoPackage.
        let dir = std::env::temp_dir().join(format!("oi-ellips-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        geopackage(&feats, &s, &dir.join("export.gpkg"), &Styles::default()).unwrap();
        let areas = crate::gis::files::geopackage(&dir.join("export.gpkg"), Some("vlakken")).unwrap();
        assert_eq!(areas.features.len(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn features_carry_layer_nlcs_and_object_data() {
        let s = site();
        let f = features(&doc(), &s, 1.0, &Options::default());
        assert_eq!(f.len(), 3, "the sheet layers stay out");
        let cable = &f[0];
        assert_eq!(cable.props["netbeheerder"], "Stedin");
        assert_eq!(cable.props["nlcs_object"], "ET_LS");
        let Geom::Line(v) = &cable.geom else { panic!() };
        let o = s.from_drawing([0.0, 0.0], 1.0);
        assert_eq!(v[0], [o[0], o[1], 1.5]);
        assert!(matches!(f[1].geom, Geom::Polygon(ref r) if r[0].len() == 5), "a closed polyline is an area");
        let Geom::Line(arc) = &f[2].geom else { panic!() };
        assert!(arc.len() > 10, "the bulge becomes arc points");
        // A half circle of radius 5 below the chord (positive bulge, left of travel? to the right for a CCW arc from (0,20) to (10,20)).
        let mid = arc[arc.len() / 2];
        assert!(((mid[0] - o[0]) - 5.0).abs() < 0.2 && ((mid[1] - o[1]) - 20.0).abs() > 4.8, "{mid:?}");
        let with = features(&doc(), &s, 1.0, &Options { annotation: true, ..Default::default() });
        assert_eq!(with.len(), 11);
        let only = features(&doc(), &s, 1.0, &Options { layers: Some("kl-et".into()), ..Default::default() });
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn geojson_is_wgs84_with_properties() {
        let s = site();
        let j: serde_json::Value = serde_json::from_str(&geojson(&features(&doc(), &s, 1.0, &Options::default()), &s, &Styles::default()).unwrap()).unwrap();
        let c = &j["features"][0]["geometry"]["coordinates"][0];
        let (lon, lat) = (c[0].as_f64().unwrap(), c[1].as_f64().unwrap());
        assert!((lon - 4.66).abs() < 0.01 && (lat - 51.81).abs() < 0.01, "{lon} {lat}");
        assert_eq!(c.as_array().unwrap().len(), 2, "NAP is not WGS84 ellipsoidal height");
        assert_eq!(j["features"][0]["properties"]["openaec:project_z"], serde_json::json!([1.5, 1.5]));
        assert_eq!(j["features"][1]["geometry"]["type"], "Polygon");
        assert_eq!(j["features"][0]["properties"]["spanning"], "0,4 kV");
    }

    #[test]
    fn geojson_keeps_project_heights_for_every_position() {
        let mut s = Site::default();
        s.crs = "EPSG:4326".into();
        let p = |x, y, z| [x, y, z];
        let feats = vec![
            GeoFeature { geom: Geom::Point(p(4.0, 52.0, 1.5)), props: BTreeMap::from([("naam".into(), "NAP-punt".into())]) },
            GeoFeature { geom: Geom::Line(vec![p(4.0, 52.0, -2.25), p(4.1, 52.0, 7.125)]), props: BTreeMap::new() },
            GeoFeature { geom: Geom::Polygon(vec![
                vec![p(4.0, 52.0, 1.0), p(4.2, 52.0, 2.0), p(4.2, 52.2, 3.0), p(4.0, 52.0, 1.0)],
                vec![p(4.1, 52.05, 4.0), p(4.15, 52.1, 5.0), p(4.1, 52.1, 6.0), p(4.1, 52.05, 4.0)],
            ]), props: BTreeMap::new() },
        ];
        let j: serde_json::Value = serde_json::from_str(&geojson(&feats, &s, &Styles::default()).unwrap()).unwrap();
        let fs = j["features"].as_array().unwrap();
        assert_eq!(fs[0]["geometry"]["coordinates"], serde_json::json!([4.0, 52.0]));
        assert_eq!(fs[0]["properties"]["openaec:project_z"], serde_json::json!(1.5));
        assert_eq!(fs[0]["properties"]["naam"], "NAP-punt");
        assert_eq!(fs[1]["properties"]["openaec:project_z"], serde_json::json!([-2.25, 7.125]));
        for pos in fs[1]["geometry"]["coordinates"].as_array().unwrap() {
            assert_eq!(pos.as_array().unwrap().len(), 2);
        }
        assert_eq!(fs[2]["properties"]["openaec:project_z"], serde_json::json!([[1.0, 2.0, 3.0, 1.0], [4.0, 5.0, 6.0, 4.0]]));
        for ring in fs[2]["geometry"]["coordinates"].as_array().unwrap() {
            for pos in ring.as_array().unwrap() {
                assert_eq!(pos.as_array().unwrap().len(), 2);
            }
        }
        assert_eq!(feats[0].props.len(), 1, "export must not mutate source attributes");
    }

    #[test]
    fn geojson_refuses_nonfinite_project_heights() {
        let s = site();
        let mut f = GeoFeature { geom: Geom::Point([104885.0, 425330.0, 1.5]), props: BTreeMap::new() };
        for z in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            f.geom = Geom::Point([104885.0, 425330.0, z]);
            assert!(geojson(&[f.clone()], &s, &Styles::default()).unwrap_err().contains("not finite"));
        }
    }

    #[test]
    fn geojson_uses_one_unused_height_property_without_overwriting_object_data() {
        let s = site();
        let first = GeoFeature { geom: Geom::Point([104885.0, 425330.0, 1.5]), props: BTreeMap::from([
            ("openaec:project_z".into(), "existing data".into()),
            ("openaec:project_z_1".into(), "also existing".into()),
        ]) };
        let second = GeoFeature { geom: Geom::Point([104886.0, 425330.0, -2.0]), props: BTreeMap::new() };
        let j: serde_json::Value = serde_json::from_str(&geojson(&[first, second], &s, &Styles::default()).unwrap()).unwrap();
        assert_eq!(j["openaec:project_z_property"], "openaec:project_z_2");
        assert_eq!(j["features"][0]["properties"]["openaec:project_z"], "existing data");
        assert_eq!(j["features"][0]["properties"]["openaec:project_z_1"], "also existing");
        assert_eq!(j["features"][0]["properties"]["openaec:project_z_2"], serde_json::json!(1.5));
        assert_eq!(j["features"][1]["properties"]["openaec:project_z_2"], serde_json::json!(-2.0));
    }

    #[test]
    fn geopackage_round_trip_through_our_reader() {
        let s = site();
        let dir = std::env::temp_dir().join(format!("oi-gpkg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("export.gpkg");
        geopackage(&features(&doc(), &s, 1.0, &Options::default()), &s, &path, &Styles::default()).unwrap();
        let lines = crate::gis::files::geopackage(&path, Some("lijnen")).unwrap();
        assert_eq!(lines.crs.as_deref(), Some("EPSG:28992"));
        assert_eq!(lines.features.len(), 2);
        assert!(lines.features.iter().any(|f| f.props.get("netbeheerder").and_then(|v| v.as_str()) == Some("Stedin")));
        let areas = crate::gis::files::geopackage(&path, Some("vlakken")).unwrap();
        assert_eq!(areas.features.len(), 1);
        assert_eq!(areas.features[0].props.get("nlcs_element").and_then(|v| v.as_str()), Some("A"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A plain GIS import of a marked export keeps the element's own
    /// attributes as one from before the restore fields did: a point with
    /// 36 attributes fills the 40 places of the object data with the
    /// export's own fields and height, and the last one, `zoning`, stays;
    /// the `cad_extra` takes none of them (#194).
    #[test]
    fn plain_import_of_a_marked_export_keeps_the_attributes_at_the_limit() {
        let s = site();
        let mut d = CadDocument::new();
        let mut attrs: Vec<(String, String)> = (1..=35).map(|i| (format!("inspectie_{i:02}"), format!("waarde {i}"))).collect();
        attrs.push(("zoning".into(), "wonen".into()));
        let mut p = EntityType::Point(ocs_plugin_api::host::codec::entities::Point::at(Vector3::new(1.0, 2.0, 0.0)));
        p.common_mut().layer = "MIJN-LAAG".into();
        p.common_mut().extended_data.add_record(crate::bridge::object_data(attrs.iter().map(|(k, v)| (k.as_str(), v.clone()))));
        d.add_entity(p).unwrap();
        let feats = features(&d, &s, 1.0, &Options { round_trip: true, ..Default::default() });
        let kept = |f: &crate::gis::vector::Feature, what: &str| {
            assert!(!f.props.contains_key(CAD_EXTRA), "{what}: {:?}", f.props.keys().collect::<Vec<_>>());
            let mut e = EntityType::Point(ocs_plugin_api::host::codec::entities::Point::default());
            e.common_mut().extended_data.add_record(crate::emit::feature_data(f));
            let data = crate::object_data::data(&e);
            assert_eq!(data.get("zoning").map(String::as_str), Some("wonen"), "{what}: {data:?}");
            assert!(attrs.iter().all(|(k, v)| data.get(k) == Some(v)), "{what}: {data:?}");
        };
        let json = geojson(&feats, &s, &Styles::default()).unwrap();
        let plain = crate::gis::files::geojson(json.as_bytes()).unwrap();
        assert_eq!(plain.features[0].props.len(), 40, "{:?}", plain.features[0].props.keys().collect::<Vec<_>>());
        kept(&plain.features[0], "GeoJSON");
        let path = std::env::temp_dir().join(format!("oi-gpkg-limit-{}.gpkg", std::process::id()));
        geopackage(&feats, &s, &path, &Styles::default()).unwrap();
        let plain = crate::gis::files::geopackage(&path, None);
        let _ = std::fs::remove_file(&path);
        kept(&plain.unwrap().features[0], "GeoPackage");
        // A text keeps its value; only its height and angle for the restore go.
        assert!(restore_field("teksthoogte", "tekst", "L") && !restore_field("teksthoogte", "punt", "L") && !restore_field("tekst", "tekst", "L"));
    }

    /// A plain GIS import of a marked export keeps the element's own
    /// attributes that the export kept apart because one of its fields had
    /// their name: `cad_extra` of a point, `teksthoogte` and `teksthoek` of
    /// a text (#194).
    #[test]
    fn plain_import_keeps_attributes_named_like_the_restore_fields() {
        let s = site();
        let mut d = CadDocument::new();
        let mut p = EntityType::Point(ocs_plugin_api::host::codec::entities::Point::at(Vector3::new(1.0, 2.0, 0.0)));
        p.common_mut().layer = "MIJN-LAAG".into();
        p.common_mut().extended_data.add_record(crate::bridge::object_data([("cad_extra", "inspection complete".to_string()), ("put", "P-12".to_string())]));
        d.add_entity(p).unwrap();
        let mut t = EntityType::Text(ocs_plugin_api::host::codec::entities::Text::with_value("Duiker", Vector3::new(5.0, 2.0, 0.0)).with_height(0.75));
        t.common_mut().layer = "MIJN-LAAG".into();
        t.common_mut().extended_data.add_record(crate::bridge::object_data([("teksthoogte", "gemeten".to_string()), ("teksthoek", "noord".to_string())]));
        d.add_entity(t).unwrap();
        let feats = features(&d, &s, 1.0, &Options { round_trip: true, ..Default::default() });
        let check = |plain: crate::gis::files::FileData, what: &str| {
            let has = |k: &str, v: &str| plain.features.iter().any(|f| f.props.get(k).and_then(|x| x.as_str()) == Some(v));
            assert!(has("cad_extra", "inspection complete") && has("put", "P-12"), "{what}: {:?}", plain.features);
            assert!(has("teksthoogte", "gemeten") && has("teksthoek", "noord"), "{what}: {:?}", plain.features);
            assert!(has("tekst", "Duiker"), "{what}");
        };
        let json = geojson(&feats, &s, &Styles::default()).unwrap();
        check(crate::gis::files::geojson(json.as_bytes()).unwrap(), "GeoJSON");
        let path = std::env::temp_dir().join(format!("oi-gpkg-apart-{}.gpkg", std::process::id()));
        geopackage(&feats, &s, &path, &Styles::default()).unwrap();
        let plain = crate::gis::files::geopackage(&path, None);
        let _ = std::fs::remove_file(&path);
        check(plain.unwrap(), "GeoPackage");
    }

    /// The layer table finds names regardless of case: an element on
    /// `ROADS` has the style of layer `Roads`, kept under `ROADS` (#194).
    #[test]
    fn layer_style_goes_under_the_name_the_elements_carry() {
        let s = site();
        let mut d = CadDocument::new();
        let mut roads = ocs_plugin_api::host::codec::tables::Layer::new("Roads");
        roads.color = Color::Index(1);
        roads.line_type = "DASHED".into();
        let _ = d.layers.add(roads);
        let mut l = Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0));
        l.common.layer = "ROADS".into();
        let _ = d.add_entity(EntityType::Line(l));
        let feats = features(&d, &s, 1.0, &Options { round_trip: true, ..Default::default() });
        let st = styles(&d, &feats, 1.0);
        assert_eq!(st.layers.get("ROADS"), Some(&LayerStyle { color: "1".into(), linetype: "DASHED".into(), lineweight: None }), "{:?}", st.layers);
    }
}
