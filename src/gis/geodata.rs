use super::crs;
use super::files::epsg_from_wkt;
use super::site::Site;

const MAPGUIDE: &[(&str, &str)] = &[
    ("LL84", "EPSG:4326"),
    ("WGS84.PSEUDOMERCATOR", "EPSG:3857"),
    ("AMERSFOORT.RD-NEW", "EPSG:28992"),
    ("RD-NEW", "EPSG:28992"),
    ("BELGE72.LAMBERT72", "EPSG:31370"),
    ("BELGE-LAMBERT-72", "EPSG:31370"),
    ("BRITISHNATGRID", "EPSG:27700"),
    ("CH1903PLUS.LV95", "EPSG:2056"),
    ("RGF93.LAMBERT-93", "EPSG:2154"),
];

pub fn epsg_from_definition(def: &str) -> Option<String> {
    let up = def.to_ascii_uppercase();
    if let Some(i) = up.find("<NAMESPACE>EPSG CODE</NAMESPACE>") {
        if let Some(j) = up[..i].rfind("<ALIAS ID=\"") {
            let code: String = up[j + 11..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if !code.is_empty() {
                return Some(format!("EPSG:{code}"));
            }
        }
    }
    if let Some(i) = up.find("<NAMESPACE>EPSG CODE</NAMESPACE>") {
        let before = &up[..i];
        if let Some(j) = before.rfind("<OBJECTID>") {
            let code: String = before[j + 10..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if !code.is_empty() {
                return Some(format!("EPSG:{code}"));
            }
        }
    }
    if ["PROJCS[", "GEOGCS[", "PROJCRS[", "GEOGCRS[", "GEODCRS[", "COMPOUNDCRS["].iter().any(|tag| up.contains(tag)) {
        return epsg_from_wkt(def);
    }
    let id = up.split("COORDINATESYSTEM ID=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or(up.trim());
    if let Some((_, c)) = MAPGUIDE.iter().find(|(n, _)| *n == id) {
        return Some((*c).into());
    }
    let utm = |prefix: &str, base: u32| -> Option<String> {
        let rest = id.strip_prefix(prefix)?;
        let zone: u32 = rest.trim_end_matches(['N', 'S']).parse().ok()?;
        let south = rest.ends_with('S');
        Some(format!("EPSG:{}", if south { base + 100 } else { base } + zone))
    };
    utm("UTM84-", 32600).or_else(|| utm("ETRS89.UTM-", 25800)).or_else(|| crs::code_for_name(id))
}

fn epsg_number(code: &str) -> Option<u32> {
    code.strip_prefix("EPSG:")?.parse().ok()
}

fn mapguide_name(code: &str) -> String {
    let Some(n) = epsg_number(code) else {
        return code.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '-' }).collect();
    };
    match n {
        28992 => "Amersfoort.RD-New".into(),
        31370 => "Belge72.Lambert72".into(),
        27700 => "BritishNatGrid".into(),
        2056 => "CH1903Plus.LV95".into(),
        2154 => "RGF93.Lambert-93".into(),
        3857 => "WGS84.PseudoMercator".into(),
        4326 => "LL84".into(),
        32601..=32660 => format!("UTM84-{}N", n - 32600),
        32701..=32760 => format!("UTM84-{}S", n - 32700),
        25801..=25860 => format!("ETRS89.UTM-{}N", n - 25800),
        _ => format!("EPSG-{n}"),
    }
}

pub fn definition_for(code: &str) -> String {
    let name = mapguide_name(code);
    let id = epsg_number(code).map_or_else(|| name.clone(), |n| format!("EPSG:{n}"));
    let alias = epsg_number(code).map_or_else(String::new, |n| {
        format!(r#"<Alias id="{n}" type="CoordinateSystem"><ObjectId>{id}</ObjectId><Namespace>EPSG Code</Namespace></Alias>"#)
    });
    let proj = crs::known(code).and_then(|info| proj4rs::proj::Proj::from_proj_string(&info.proj4).ok());
    let root = if crs::is_geographic(code) { "GeographicCoordinateSystem" } else { "ProjectedCoordinateSystem" };
    let unit = proj.as_ref().map(|p| p.units()).filter(|u| !u.is_empty()).map_or_else(String::new, |u| format!(r#" uom="{u}""#));
    let axes = proj.as_ref().map_or(*b"enu", |p| *p.axis());
    let axis = |index: usize| {
        let (name, direction) = match axes[index] {
            b'e' => ("Easting", "East"),
            b'w' => ("Westing", "West"),
            b'n' => ("Northing", "North"),
            b's' => ("Southing", "South"),
            _ => ("Unknown", "Unknown"),
        };
        let order = index + 1;
        let abbreviation = axes[index].to_ascii_uppercase() as char;
        format!("<CoordinateSystemAxis><AxisOrder>{order}</AxisOrder><AxisName>{name}</AxisName><AxisAbbreviation>{abbreviation}</AxisAbbreviation><AxisDirection>{direction}</AxisDirection></CoordinateSystemAxis>")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16" standalone="no" ?><Dictionary version="1.0" xmlns="http://www.osgeo.org/mapguide/coordinatesystem"><{root} id="{id}"><Name>{name}</Name><Axis{unit}>{}{}</Axis></{root}>{alias}</Dictionary>"#,
        axis(0), axis(1)
    )
}

pub fn location_for(site: &Site, unit_factor: f64) -> ocs_plugin_api::host::GeoLocation {
    let f = if unit_factor > 0.0 { unit_factor } else { 1.0 };
    ocs_plugin_api::host::GeoLocation {
        coordinate_system: site.crs.clone(),
        design_point: { let [x, y] = site.to_drawing([site.origin_e, site.origin_n], f); [x, y, 0.0] },
        reference_point: [site.origin_e, site.origin_n, 0.0],
        north_direction: [0.0, 1.0],
    }
}

pub fn geodata_for(site: &Site, unit_factor: f64) -> ocs_plugin_api::host::codec::objects::GeoData {
    use ocs_plugin_api::host::codec::{Vector2, Vector3};
    let f = if unit_factor > 0.0 { unit_factor } else { 1.0 };
    let at = location_for(site, f);
    let mut g = ocs_plugin_api::host::codec::objects::GeoData::new();
    g.version = 2;
    g.coordinate_type = 1;
    g.design_point = Vector3::new(at.design_point[0], at.design_point[1], 0.0);
    g.reference_point = Vector3::new(at.reference_point[0], at.reference_point[1], 0.0);
    g.north_direction = Vector2::new(at.north_direction[0], at.north_direction[1]);
    g.up_direction = Vector3::new(0.0, 0.0, 1.0);
    const INSUNITS: [(i32, f64); 10] = [(1, 0.0254), (2, 0.3048), (3, 1609.344), (4, 0.001), (5, 0.01), (6, 1.0), (7, 1000.0), (10, 0.9144), (14, 0.1), (21, 1200.0 / 3937.0)];
    let units = INSUNITS.iter().find(|(_, metres)| (metres * f - 1.0).abs() < 1e-9).map_or(0, |(code, _)| *code);
    g.horizontal_unit_scale = 1.0 / f;
    g.vertical_unit_scale = 1.0 / f;
    g.horizontal_units = units;
    g.vertical_units = units;
    g.scale_estimation_method = 1;
    g.coordinate_system_definition = definition_for(&site.crs);
    g
}

pub fn set_geodata(doc: &mut ocs_plugin_api::host::codec::CadDocument, site: &Site, unit_factor: f64) -> Result<(), String> {
    use ocs_plugin_api::host::codec::objects::ObjectType;
    use ocs_plugin_api::host::codec::tables::TableEntry;
    let ms = doc.block_records.get("*Model_Space").map(|b| b.handle()).ok_or(crate::lang::tr("geen modelruimte in de tekening", "no model space in the drawing"))?;
    let old: Vec<_> = doc.objects.iter().filter(|(_, o)| matches!(o, ObjectType::GeoData(_))).map(|(h, _)| *h).collect();
    for h in &old {
        doc.objects.remove(h);
    }
    let dict = doc.ensure_extension_dictionary(ms);
    let handle = doc.allocate_handle();
    let mut g = geodata_for(site, unit_factor);
    g.handle = handle;
    g.owner = dict;
    g.host_block = ms;
    doc.objects.insert(handle, ObjectType::GeoData(Box::new(g)));
    match doc.objects.get_mut(&dict) {
        Some(ObjectType::Dictionary(d)) => {
            d.entries.retain(|(k, h)| k != "ACAD_GEOGRAPHICDATA" && !old.contains(h));
            d.entries.push(("ACAD_GEOGRAPHICDATA".into(), handle));
            if !d.hard_owner_entries.iter().any(|k| k == "ACAD_GEOGRAPHICDATA") {
                d.hard_owner_entries.push("ACAD_GEOGRAPHICDATA".into());
            }
            Ok(())
        }
        _ => Err(crate::lang::tr("de modelruimte heeft geen woordenboek voor GEODATA", "the model space has no dictionary for GEODATA").into()),
    }
}

#[derive(Clone, Debug)]
pub struct GeoLocation {
    pub coordinate_type: i16,
    pub design_point: [f64; 2],
    pub reference_point: [f64; 2],
    pub definition: String,
    pub unit_scale: f64,
    pub north: [f64; 2],
}

impl GeoLocation {
    pub fn of_drawing(doc: &ocs_plugin_api::host::codec::CadDocument) -> Option<Self> {
        use ocs_plugin_api::host::codec::objects::ObjectType;
        doc.objects.values().find_map(|o| match o {
            ObjectType::GeoData(g) => Some(Self {
                coordinate_type: g.coordinate_type,
                design_point: [g.design_point.x, g.design_point.y],
                reference_point: [g.reference_point.x, g.reference_point.y],
                definition: if g.coordinate_system_definition.is_empty() { g.coordinate_system_wkt.clone() } else { g.coordinate_system_definition.clone() },
                unit_scale: g.horizontal_unit_scale,
                north: [g.north_direction.x, g.north_direction.y],
            }),
            _ => None,
        })
    }
}

pub fn site_from(g: &GeoLocation, unit_factor: f64) -> Result<Site, String> {
    let code = epsg_from_definition(&g.definition).ok_or_else(|| {
        let name = g.definition.split_once("CoordinateSystem id=\"").and_then(|(_, id)| id.split('"').next()).unwrap_or(&g.definition);
        let said = super::files::named_system(name).err().unwrap_or_else(|| super::files::Unresolved::named(Some(name.to_string()), None));
        said.reason("GEODATA")
    })?;
    crs::ensure(&code)?;
    let tilt = g.north[0].atan2(g.north[1]).abs();
    if g.north != [0.0, 0.0] && tilt > 1e-6 {
        return Err(format!("GEODATA: north is turned {:.2}°; Open Infra works north-up", tilt.to_degrees()));
    }
    let f = if unit_factor > 0.0 { unit_factor } else { 1.0 };
    let mut site = Site::default();
    let projected = matches!(g.coordinate_type, 1 | 2) && !crs::is_geographic(&code);
    if projected {
        site.choose_crs(&code)?;
        let per = f * site.crs_unit_in_metres();
        let o = [g.reference_point[0] - g.design_point[0] / per, g.reference_point[1] - g.design_point[1] / per];
        site.absolute = o[0].abs() < 1e-3 && o[1].abs() < 1e-3;
        let at = if site.absolute { g.reference_point } else { o };
        site.set_origin(at[0], at[1])?;
    } else {
        let (lon, lat) = (g.reference_point[0], g.reference_point[1]);
        if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
            return Err("GEODATA: geographic reference point out of range".into());
        }
        if g.design_point != [0.0, 0.0] {
            return Err("GEODATA: a geographic location with the design point away from 0,0 is not supported".into());
        }
        site.lon = lon;
        site.lat = lat;
        site.absolute = false;
        site.use_crs(&crs::suggest(lon, lat))?;
    }
    site.label = format!("GEODATA ({})", site.crs);
    Ok(site)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions() {
        let xml = r#"<?xml version="1.0"?><Dictionary><Alias id="28992" type="CoordinateSystem"><ObjectId>28992</ObjectId><Namespace>EPSG Code</Namespace></Alias><CoordinateSystem id="Amersfoort.RD-New"/></Dictionary>"#;
        assert_eq!(epsg_from_definition(xml).as_deref(), Some("EPSG:28992"));
        assert_eq!(epsg_from_definition(r#"<Dictionary><CoordinateSystem id="UTM84-32N"></CoordinateSystem></Dictionary>"#).as_deref(), Some("EPSG:32632"));
        assert_eq!(epsg_from_definition(r#"<Dictionary><CoordinateSystem id="BritishNatGrid"/></Dictionary>"#).as_deref(), Some("EPSG:27700"));
        assert_eq!(epsg_from_definition(r#"PROJCS["Amersfoort / RD New",AUTHORITY["EPSG","28992"]]"#).as_deref(), Some("EPSG:28992"));
    }

    #[test]
    fn written_definitions_read_back() {
        for code in ["EPSG:28992", "EPSG:32631", "EPSG:25832", "EPSG:2056", "EPSG:3006"] {
            assert_eq!(epsg_from_definition(&definition_for(code)).as_deref(), Some(code), "{code}");
        }
        let acad = r#"<Alias id="27700" type="CoordinateSystem"><ObjectId>OSGB-7P_2</ObjectId><Namespace>EPSG Code</Namespace></Alias>"#;
        assert_eq!(epsg_from_definition(acad).as_deref(), Some("EPSG:27700"));
    }

    #[test]
    fn geodata_round_trip_through_a_dwg() {
        use ocs_plugin_api::host::codec::objects::ObjectType;
        use ocs_plugin_api::host::codec::{CadDocument, DwgReader, DwgWriter};
        for (absolute, f) in [(false, 1.0), (true, 1.0), (false, 1000.0)] {
            let mut site = Site::default();
            site.crs = "EPSG:28992".into();
            site.set_origin(104885.0, 425330.0).unwrap();
            site.absolute = absolute;
            let mut doc = CadDocument::new();
            set_geodata(&mut doc, &site, f).unwrap();
            set_geodata(&mut doc, &site, f).unwrap();
            let path = std::env::temp_dir().join(format!("oi-geodata-{}-{absolute}-{f}.dwg", std::process::id()));
            DwgWriter::write_to_file(&path, &doc).unwrap();
            let back = DwgReader::from_file(&path).unwrap().read().unwrap();
            let _ = std::fs::remove_file(&path);
            let gs: Vec<_> = back.objects.values().filter_map(|o| match o { ObjectType::GeoData(g) => Some(g), _ => None }).collect();
            assert_eq!(gs.len(), 1, "one GEODATA object");
            let g = gs[0];
            let loc = GeoLocation { coordinate_type: g.coordinate_type, design_point: [g.design_point.x, g.design_point.y], reference_point: [g.reference_point.x, g.reference_point.y], definition: g.coordinate_system_definition.clone(), unit_scale: g.horizontal_unit_scale, north: [g.north_direction.x, g.north_direction.y] };
            let s = site_from(&loc, f).unwrap();
            assert_eq!((s.crs.as_str(), s.absolute), ("EPSG:28992", absolute));
            assert!((s.origin_e - 104885.0).abs() < 1e-6 && (s.origin_n - 425330.0).abs() < 1e-6);
            let ms = back.block_records.get("*Model_Space").map(|b| ocs_plugin_api::host::codec::tables::TableEntry::handle(b)).unwrap();
            let dict = back.extension_dictionary_handle(ms).expect("model space extension dictionary");
            match back.objects.get(&dict) {
                Some(ObjectType::Dictionary(d)) => assert!(d.entries.iter().any(|(k, h)| k == "ACAD_GEOGRAPHICDATA" && *h == g.handle)),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn projected_site() {
        let g = GeoLocation { coordinate_type: 2, design_point: [0.0, 0.0], reference_point: [155000.0, 463000.0], definition: "<CoordinateSystem id=\"Amersfoort.RD-New\"/>".into(), unit_scale: 1.0, north: [0.0, 1.0] };
        let s = site_from(&g, 1.0).unwrap();
        assert_eq!(s.crs, "EPSG:28992");
        assert!(!s.absolute);
        assert!((s.origin_e - 155000.0).abs() < 1e-6);
        let abs = GeoLocation { design_point: [155000.0, 463000.0], ..g };
        assert!(site_from(&abs, 1.0).unwrap().absolute);
    }
}
