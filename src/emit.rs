use ocs_plugin_api::host::codec::{
    entities::{RasterImage, TextHorizontalAlignment, TextVerticalAlignment, Viewport, Wipeout},
    Circle, Color, EntityType, LwPolyline, Text, Vector2, Vector3,
};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};

use crate::gis::raster::PlacedImage;
use crate::gis::site::Site;
use crate::gis::crs::XY;
use crate::gis::vector::{AreaId, Feature, Stroke};
use crate::object_data::Part;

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

pub(crate) fn feature_data(feature: &Feature) -> ExtendedDataRecord {
    let pairs = feature.props.iter().filter_map(|(k, v)| attribute_text(v).map(|s| (k.as_str(), s)));
    crate::bridge::object_data(pairs.take(40))
}

pub(crate) fn viewport(c: XY, [width, height]: XY, target: XY, view_height: f64, twist: f64, layer: &str, data: &ExtendedDataRecord) -> EntityType {
    let mut vp = Viewport::new();
    vp.center = Vector3::new(c[0], c[1], 0.0);
    vp.width = width;
    vp.height = height;
    vp.view_target = Vector3::new(target[0], target[1], 0.0);
    vp.view_center = Vector3::new(0.0, 0.0, 0.0);
    vp.view_direction = Vector3::new(0.0, 0.0, 1.0);
    vp.view_height = view_height;
    vp.twist_angle = twist;
    vp.custom_scale = vp.height / vp.view_height;
    vp.status.locked = true;
    let mut e = EntityType::Viewport(Box::new(vp));
    let cm = e.common_mut();
    cm.layer = layer.to_string();
    cm.extended_data.add_record(data.clone());
    e
}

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
            img.set_transparent(p.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")));
            on_layer(EntityType::RasterImage(img.into()), layer)
        })
        .collect()
}

pub(crate) fn clean_name(name: &str) -> String {
    clean(name, true, false)
}

pub fn layer_name(prefix: &str, name: &str) -> String {
    cut(clean_name(&format!("{prefix}-{name}")).to_uppercase())
}

pub(crate) fn value_layer_name(base: &str, value: &str) -> String {
    cut(format!("{base}-{}", clean_name(value)).to_uppercase())
}

pub(crate) fn overlong_value_layer(base: &str, value: &str) -> Option<String> {
    const VALUE_ROOM: usize = 30;
    let own = format!("{base}-{value}").to_uppercase();
    let value = clean_name(value);
    (format!("{base}-{value}").to_uppercase().len() > LAYER_NAME_LEN).then(|| {
        let mut tail = format!("-{value}").to_uppercase();
        tail.truncate(tail.floor_char_boundary(VALUE_ROOM));
        let head = base.to_uppercase();
        let head = &head[..head.floor_char_boundary(LAYER_NAME_LEN - crate::bridge::CODE_LEN - tail.len())];
        crate::bridge::coded(&format!("{head}{tail}"), &own, LAYER_NAME_LEN)
    })
}

pub(crate) fn spaced_layer_name(prefix: &str, name: &str) -> String {
    cut(format!("{prefix}-{}", clean(name, true, true)).to_uppercase())
}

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

const LAYER_NAME_LEN: usize = 60;

fn cut(mut s: String) -> String {
    s.truncate(s.floor_char_boundary(LAYER_NAME_LEN));
    s
}

fn styled(mut e: EntityType, layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    let c = e.common_mut();
    c.layer = layer.to_string();
    c.color = Color::ByLayer;
    c.linetype_scale = ltscale;
    if let Some(r) = data.filter(|r| !r.is_empty()) {
        c.extended_data.add_record(r.clone());
    }
    e
}

pub fn polylines<S: Copy + Into<Stroke>>(lines: &[(Vec<XY>, S)], layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> Vec<EntityType> {
    lines
        .iter()
        .map(|(pts, stroke)| {
            let stroke: Stroke = (*stroke).into();
            polyline(pts, stroke, !stroke.is_closed(), layer, ltscale, data)
        })
        .collect()
}

pub(crate) fn polyline(pts: &[XY], stroke: impl Into<Stroke>, plinegen: bool, layer: &str, ltscale: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    let mut lw = LwPolyline::new();
    for p in pts {
        lw.add_point_with_bulge(Vector2::new(p[0], p[1]), 0.0);
    }
    let stroke = stroke.into();
    lw.is_closed = stroke.is_closed();
    lw.plinegen = plinegen;
    let mut e = styled(EntityType::LwPolyline(lw), layer, ltscale, data);
    let own = |area: AreaId| {
        area.of_object(data.into_iter().flat_map(|d| &d.values).filter_map(|v| match v {
            XDataValue::String(s) => Some(s.as_str()),
            _ => None,
        }))
    };
    match stroke {
        Stroke::Outline(area) => Part::Outline(own(area)).mark(&mut e),
        Stroke::Hole(area) => Part::Hole(own(area)).mark(&mut e),
        Stroke::Open | Stroke::Closed => {}
    }
    e
}

pub fn markers(points: &[XY], layer: &str, radius: f64, data: Option<&ExtendedDataRecord>) -> Vec<EntityType> {
    points
        .iter()
        .map(|&p| {
            let mut e = marker(p, layer, radius, data);
            Part::Symbol.mark(&mut e);
            e
        })
        .collect()
}

pub(crate) fn marker(p: XY, layer: &str, radius: f64, data: Option<&ExtendedDataRecord>) -> EntityType {
    styled(EntityType::Circle(Circle::from_center_radius(Vector3::new(p[0], p[1], 0.0), radius)), layer, 1.0, data)
}

pub(crate) fn symbol(at: XY, block: &str, scale: f64, layer: &str, data: Option<&ExtendedDataRecord>) -> EntityType {
    let insert = ocs_plugin_api::host::codec::entities::Insert::new(block, Vector3::new(at[0], at[1], 0.0)).with_scale(scale, scale, scale);
    styled(EntityType::Insert(insert.into()), layer, 1.0, data)
}

pub fn text(at: XY, value: &str, height: f64, rotation: f64, layer: &str, data: Option<&ExtendedDataRecord>) -> EntityType {
    let p = Vector3::new(at[0], at[1], 0.0);
    let mut t = Text::with_value(value.to_string(), p).with_height(height);
    t.rotation = rotation;
    t.horizontal_alignment = TextHorizontalAlignment::Center;
    t.vertical_alignment = TextVerticalAlignment::Middle;
    t.alignment_point = Some(p);
    styled(EntityType::Text(t.into()), layer, 1.0, data)
}

pub fn papers_under(table: [f64; 4], [heading_width, heading_height]: [f64; 2], layer: &str) -> [EntityType; 2] {
    let [left, _, _, top] = table;
    [table, [left, top, left + heading_width, top + heading_height]].map(|area| paper_under(area, layer))
}

fn paper_under([x0, y0, x1, y1]: [f64; 4], layer: &str) -> EntityType {
    let mut paper = on_layer(EntityType::Wipeout(Wipeout::rectangular(Vector3::new(x0, y0, 0.0), x1 - x0, y1 - y0)), layer);
    paper.common_mut().color = PAPER;
    paper
}

const PAPER: Color = Color::Rgb { r: 255, g: 255, b: 255 };

pub const POINT_MARKER_RADIUS: f64 = 0.25;
const FROM_POINT_TO_ITS_TEXT: f64 = 0.55;

pub fn text_beside_point(point: XY, value: &str, height: f64, layer: &str, data: Option<&ExtendedDataRecord>) -> EntityType {
    let mut beside = text([point[0] + height * FROM_POINT_TO_ITS_TEXT, point[1]], value, height, 0.0, layer, data);
    if let EntityType::Text(text) = &mut beside {
        text.horizontal_alignment = TextHorizontalAlignment::Left;
    }
    beside
}

pub fn point_beside_text(text: &Text) -> Option<Vector3> {
    let beside = (TextHorizontalAlignment::Left, TextVerticalAlignment::Middle);
    ((text.horizontal_alignment, text.vertical_alignment) == beside).then(|| text_anchor(text) - Vector3::new(text.height * FROM_POINT_TO_ITS_TEXT, 0.0, 0.0))
}

pub fn text_on_its_point(text: &Text) -> Option<Text> {
    let point = point_beside_text(text)?;
    Some(Text { horizontal_alignment: TextHorizontalAlignment::Center, insertion_point: point, alignment_point: Some(point), ..text.clone() })
}

pub fn text_anchor(text: &Text) -> Vector3 {
    use TextHorizontalAlignment::{Aligned, Fit, Left};
    match (text.horizontal_alignment, text.vertical_alignment) {
        (Aligned | Fit, _) | (Left, TextVerticalAlignment::Baseline) => text.insertion_point,
        _ => text.alignment_point.unwrap_or(text.insertion_point),
    }
}

pub fn readable(angle: f64) -> f64 {
    let a = angle.rem_euclid(std::f64::consts::TAU);
    if a > std::f64::consts::FRAC_PI_2 && a <= 3.0 * std::f64::consts::FRAC_PI_2 {
        a - std::f64::consts::PI
    } else {
        a
    }
}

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

    #[test]
    fn a_feature_without_attributes_is_drawn_without_object_data() {
        let named = Feature { props: [("naam".to_string(), Value::String("put 1".into()))].into_iter().collect(), ..Default::default() };
        let mut doc = CadDocument::new();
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

    #[test]
    fn layer_names_have_no_whitespace() {
        assert_eq!(super::layer_name("GIS-WMS", "Luchtfoto 2025 (8 cm)"), "GIS-WMS-LUCHTFOTO_2025_(8_CM)");
        assert_eq!(super::layer_name("GIS", "AHN4 puntenwolk"), "GIS-AHN4_PUNTENWOLK");
        assert_eq!(super::layer_name("Mijn laag", "a/b"), "MIJN_LAAG-A-B");
        assert_eq!(super::spaced_layer_name("GIS-WMS", "Luchtfoto 2025 (8 cm)"), "GIS-WMS-LUCHTFOTO 2025 (8 CM)");
        assert_eq!(super::spaced_layer_name("GIS", "a/b"), "GIS-A-B");
        assert_eq!(super::value_layer_name("Adressen-2025,1", "Hoofd straat"), "ADRESSEN-2025,1-HOOFD_STRAAT");
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        let name = format!("{}\u{a0}Éé", "a".repeat(54));
        let cut = super::layer_name("GIS", &name);
        assert_eq!(cut, format!("GIS-{}_", "A".repeat(54)));
        assert!(super::spaced_layer_name("GIS", &name).len() <= 60);
    }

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
