//! GIS engine output → Open CAD Studio (DWG) entities.

use ocs_plugin_api::host::codec::{
    entities::{RasterImage, TextHorizontalAlignment, TextVerticalAlignment},
    Circle, Color, EntityType, LwPolyline, Text, Vector2, Vector3,
};
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::gis::raster::PlacedImage;
use crate::gis::site::Site;
use crate::gis::crs::XY;
use crate::gis::vector::Feature;

fn on_layer(mut e: EntityType, layer: &str) -> EntityType {
    let c = e.common_mut();
    c.layer = layer.to_string();
    c.color = Color::ByLayer;
    e
}

pub(crate) fn attribute_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) if s.trim().is_empty() => None,
        serde_json::Value::String(s) => Some(s.trim().to_string()),
        other => Some(other.to_string()),
    }
}

/// Use the same bounded `key=value` XDATA for web features and local files.
pub(crate) fn feature_data(feature: &Feature) -> ExtendedDataRecord {
    let pairs = feature.props.iter().filter_map(|(k, v)| attribute_text(v).map(|s| (k.as_str(), s)));
    crate::bridge::object_data(pairs.take(40))
}

/// IMAGE entities for downloaded map tiles (lower-left insertion, Y north).
pub fn images(site: &Site, placed: &[PlacedImage], layer: &str, unit_factor: f64, fade: u8) -> Vec<EntityType> {
    placed
        .iter()
        .map(|p| {
            let ll = site.to_drawing([p.bbox[0], p.bbox[1]], unit_factor);
            let ur = site.to_drawing([p.bbox[2], p.bbox[3]], unit_factor);
            let mut img = RasterImage::with_size(
                &p.path.to_string_lossy(),
                Vector3::new(ll[0], ll[1], 0.0),
                p.px[0] as f64,
                p.px[1] as f64,
                ur[0] - ll[0],
                ur[1] - ll[1],
            );
            img.fade = fade.min(90);
            // PNG maps (cadastre, Natura 2000, …) lie over the photo: let
            // their transparent background show what is beneath.
            img.set_transparent(p.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")));
            on_layer(EntityType::RasterImage(img), layer)
        })
        .collect()
}

/// A layer or layer group name: characters a DWG layer name cannot hold
/// (`<>/\":;?*|,=` and the backquote) become '-', except a decimal comma:
/// it becomes a point, so the PDOK title "… 0,5m" keeps reading as half a
/// metre (#160). Whitespace becomes '_', as OCS reads
/// `LAYERGROUP ADD <group> <layers>` word by word (#143).
pub(crate) fn clean_name(name: &str) -> String {
    clean(name, true, false)
}

/// Layer for imported data: `PREFIX-NAME` ([`clean_name`]) in capitals, at
/// most 60 bytes.
pub fn layer_name(prefix: &str, name: &str) -> String {
    cut(clean_name(&format!("{prefix}-{name}")).to_uppercase())
}

/// The layer of `value` after layer `base`: only the value is cleaned
/// ([`clean_name`]), as [`spaced_layer_name`] does, so a typed base keeps
/// what it has (`ADRESSEN-2025,1-CENTRUM`); in capitals, at most 60 bytes.
pub(crate) fn value_layer_name(base: &str, value: &str) -> String {
    cut(format!("{base}-{}", clean_name(value)).to_uppercase())
}

/// The name [`layer_name`] gave before #143, spaces kept.
pub(crate) fn spaced_layer_name(prefix: &str, name: &str) -> String {
    cut(format!("{prefix}-{}", clean(name, true, true)).to_uppercase())
}

/// The name [`layer_name`] gave before #160 (and #143), when it differs
/// from [`spaced_layer_name`]: a decimal comma became '-' ("… 0-5M").
pub fn layer_name_before_160(prefix: &str, name: &str) -> Option<String> {
    let old = cut(format!("{prefix}-{}", clean(name, false, true)).to_uppercase());
    (old != spaced_layer_name(prefix, name)).then_some(old)
}

fn clean(name: &str, decimal_point: bool, keep_spaces: bool) -> String {
    let chars: Vec<char> = name.chars().collect();
    let digit = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(char::is_ascii_digit);
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            if decimal_point && c == ',' && digit(i.checked_sub(1)) && digit(Some(i + 1)) {
                '.'
            } else if "<>/\\\":;?*|,=`".contains(c) {
                '-'
            } else if c.is_whitespace() && !keep_spaces {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// At most 60 bytes, cut between characters.
fn cut(mut s: String) -> String {
    s.truncate(s.floor_char_boundary(60));
    s
}

// ── NLCS output: one entity per object part, ByLayer, with object data ──────

fn styled(mut e: EntityType, layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    let c = e.common_mut();
    c.layer = layer.to_string();
    c.color = Color::ByLayer;
    c.linetype_scale = ltscale;
    // An empty record makes the DWG unreadable (#153).
    if let Some(r) = data.filter(|r| !r.is_empty()) {
        c.extended_data.add_record(r.clone());
    }
    e
}

/// Polylines and rings. `ltscale` turns the NLCS paper-millimetre linetypes
/// into drawing units (scale / 1000 × units per metre).
pub fn polylines(lines: &[(Vec<XY>, bool)], layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> Vec<EntityType> {
    lines
        .iter()
        .map(|(pts, closed)| polyline(pts, *closed, !*closed, layer, ltscale, data))
        .collect()
}

pub(crate) fn polyline(pts: &[XY], closed: bool, plinegen: bool, layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    let mut lw = LwPolyline::new();
    for p in pts {
        lw.add_point_with_bulge(Vector2::new(p[0], p[1]), 0.0);
    }
    lw.is_closed = closed;
    lw.plinegen = plinegen;
    styled(EntityType::LwPolyline(lw), layer, ltscale, data)
}

/// Point objects as small circles (NLCS element S without its block).
pub fn markers(points: &[XY], layer: &str, radius: f64, data: Option<&ExtendedDataRecord>) -> Vec<EntityType> {
    points
        .iter()
        .map(|&p| marker(p, layer, radius, data))
        .collect()
}

pub(crate) fn marker(p: XY, layer: &str, radius: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    styled(EntityType::Circle(Circle::from_center_radius(Vector3::new(p[0], p[1], 0.0), radius)), layer, 1.0, data)
}

/// A centred, rotated text (`rotation` in radians, counter-clockwise).
pub fn text(at: XY, value: &str, height: f64, rotation: f64, layer: &str, data: Option<&ExtendedDataRecord>) -> EntityType {
    let p = Vector3::new(at[0], at[1], 0.0);
    let mut t = Text::with_value(value.to_string(), p).with_height(height);
    t.rotation = rotation;
    t.horizontal_alignment = TextHorizontalAlignment::Center;
    t.vertical_alignment = TextVerticalAlignment::Middle;
    t.alignment_point = Some(p);
    styled(EntityType::Text(t), layer, 1.0, data)
}

/// Reading direction for a text along a segment: never upside down.
pub fn readable(angle: f64) -> f64 {
    let a = angle.rem_euclid(std::f64::consts::TAU);
    if a > std::f64::consts::FRAC_PI_2 && a <= 3.0 * std::f64::consts::FRAC_PI_2 {
        a - std::f64::consts::PI
    } else {
        a
    }
}

/// The middle of a line's longest segment and that segment's direction.
pub fn label_spot(pts: &[XY]) -> Option<(XY, f64)> {
    pts.windows(2)
        .map(|w| (w[0], w[1], (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])))
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .filter(|s| s.2 > 0.0)
        .map(|(a, b, _)| ([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0], (b[1] - a[1]).atan2(b[0] - a[0])))
}

#[cfg(test)]
mod tests {
    use ocs_plugin_api::host::codec::{tables::AppId, CadDocument, DwgReader, DwgWriter};
    use serde_json::Value;

    use super::*;
    use crate::bridge::XDATA_APP;

    /// A feature without attributes (a CSV of only x,y) is drawn without
    /// object data: an empty OPENINFRA record does not come back out of a
    /// DWG (#153). A feature with attributes keeps its record.
    #[test]
    fn a_feature_without_attributes_is_drawn_without_object_data() {
        let named = Feature { props: [("naam".to_string(), Value::String("put 1".into()))].into_iter().collect(), ..Default::default() };
        let mut doc = CadDocument::new();
        // As OCS registers it with the first record (`bridge::register_object_data`).
        let mut app = AppId::new(XDATA_APP);
        app.handle = doc.allocate_handle();
        doc.app_ids.add(app).unwrap();
        for feature in [Feature::default(), named] {
            for e in markers(&[[1.0, 2.0]], "0", 0.25, Some(&feature_data(&feature))) {
                doc.add_entity(e).unwrap();
            }
        }
        let path = std::env::temp_dir().join(format!("oi-object-data-{}.dwg", std::process::id()));
        DwgWriter::write_to_file(&path, &doc).unwrap();
        let back = DwgReader::from_file(&path).unwrap().read();
        let _ = std::fs::remove_file(&path);
        let back = back.unwrap();
        let with_data: Vec<bool> = back.model_space_entities().map(|e| e.common().extended_data.get_record(XDATA_APP).is_some()).collect();
        assert_eq!(with_data, [false, true]);
    }

    /// A layer name is one word on OCS's command line, so an import's
    /// layers can be named in its layer group (#143).
    #[test]
    fn layer_names_have_no_whitespace() {
        assert_eq!(super::layer_name("GIS-WMS", "Luchtfoto 2025 (8 cm)"), "GIS-WMS-LUCHTFOTO_2025_(8_CM)");
        assert_eq!(super::layer_name("GIS", "AHN4 puntenwolk"), "GIS-AHN4_PUNTENWOLK");
        assert_eq!(super::layer_name("Mijn laag", "a/b"), "MIJN_LAAG-A-B");
        // Drawings from before #143 kept the spaces.
        assert_eq!(super::spaced_layer_name("GIS-WMS", "Luchtfoto 2025 (8 cm)"), "GIS-WMS-LUCHTFOTO 2025 (8 CM)");
        assert_eq!(super::spaced_layer_name("GIS", "a/b"), "GIS-A-B");
        // After a typed base, only the value is cleaned (#143).
        assert_eq!(super::value_layer_name("Adressen-2025,1", "Hoofd straat"), "ADRESSEN-2025,1-HOOFD_STRAAT");
    }

    /// A long name is cut to 60 bytes on a character boundary: a non-breaking
    /// space (two bytes) becomes `_` (one), so `É` straddles byte 60 (#143).
    #[test]
    fn a_long_name_is_cut_between_characters() {
        let name = format!("{}\u{a0}Éé", "a".repeat(54));
        let cut = super::layer_name("GIS", &name);
        assert_eq!(cut, format!("GIS-{}_", "A".repeat(54)));
        assert!(super::spaced_layer_name("GIS", &name).len() <= 60);
    }

    /// "0,5m" means half a metre: the decimal comma becomes a point (#160).
    /// Other commas and characters a layer name cannot hold still become
    /// '-'; a long name is cut on a whole character.
    #[test]
    fn a_layer_name_keeps_the_decimal_comma_as_a_point() {
        use super::{layer_name, layer_name_before_160};
        let title = "Digital Terrain Model (DTM) 0,5m";
        assert_eq!(layer_name("GIS-WMS", title), "GIS-WMS-DIGITAL_TERRAIN_MODEL_(DTM)_0.5M");
        assert_eq!(super::spaced_layer_name("GIS-WMS", title), "GIS-WMS-DIGITAL TERRAIN MODEL (DTM) 0.5M");
        assert_eq!(layer_name_before_160("GIS-WMS", title).as_deref(), Some("GIS-WMS-DIGITAL TERRAIN MODEL (DTM) 0-5M"));
        assert_eq!(layer_name("GIS", "Kabels, leidingen 1,5,"), "GIS-KABELS-_LEIDINGEN_1.5-");
        assert_eq!(layer_name_before_160("GIS", "Luchtfoto 8 cm"), None);
        assert_eq!(layer_name("GIS", "a<b>c/d\\e\"f:g;h?i*j|k=l`m,n"), "GIS-A-B-C-D-E-F-G-H-I-J-K-L-M-N");
        let long = layer_name("GIS", &format!("{}ë", "x".repeat(55)));
        assert_eq!(long, format!("GIS-{}", "X".repeat(55)));
    }
}
