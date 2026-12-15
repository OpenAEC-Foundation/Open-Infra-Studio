//! Grondlichamen via dezelfde IFC-export als GIS_IFC en CIV_IFC.
use std::path::Path;

use ocs_plugin_api::host::codec::{
    entities::{Mesh, MeshFace, Polyline3D},
    CadDocument, Circle, EntityType, Handle, LwPolyline, Vector2, Vector3,
};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use open_infra::{gis::site::Site, ifc};

fn add(doc: &mut CadDocument, mut entity: EntityType, layer: &str, data: &[(&str, &str)]) {
    let common = entity.common_mut();
    common.layer = layer.into();
    if !data.is_empty() {
        common
            .extended_data
            .add_record(open_infra::bridge::object_data(
                data.iter().map(|(k, v)| (*k, v.to_string())),
            ));
    }
    doc.add_entity(entity).unwrap();
}

fn mesh(points: &[[f64; 3]], triangles: &[[usize; 3]]) -> EntityType {
    let mut mesh = Mesh::new();
    mesh.vertices = points
        .iter()
        .map(|p| Vector3::new(p[0], p[1], p[2]))
        .collect();
    mesh.faces = triangles
        .iter()
        .map(|t| MeshFace::new(t.to_vec()))
        .collect();
    EntityType::Mesh(mesh)
}

fn add_road(doc: &mut CadDocument, design: &[[f64; 3]; 4]) {
    let mut axis = LwPolyline::new();
    for point in &design[..2] {
        axis.add_point_with_bulge(Vector2::new(point[0], point[1]), 0.0);
    }
    add(doc, EntityType::LwPolyline(axis), "N-XX-AM-AS-G", &[("as", "A1")]);
    add(
        doc,
        mesh(design, &[[0, 1, 2], [0, 2, 3]]),
        "N-XX-OG-TRIANGULATIE-G",
        &[("as", "A1"), ("corridor", "Proefvak")],
    );
}

fn volumes(output: &str) -> Vec<f64> {
    output.lines().filter(|line| line.contains("'Volume'")).map(|line| {
        let (_, value) = line.split_once("IFCREAL(").unwrap();
        value.split_once(')').unwrap().0.parse().unwrap()
    }).collect()
}

fn check_cut_host(output: &str, name: &str) {
    let name = format!("'{name}'");
    let host = output.lines().find(|line| line.contains("IFCGEOGRAPHICELEMENT(")
        && line.contains(&name)).unwrap().split_once('=').unwrap().0.trim();
    let reference = format!(",{host},");
    let count = output.lines().filter(|line| line.contains("IFCRELVOIDSELEMENT(") && line.contains(&reference)).count();
    assert_eq!(count, 1, "cuts hosted by {name}");
}

fn check_earthworks(name: &str, centre: f64, level: f64, expected: &[f64]) {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ifc-test");
    std::fs::create_dir_all(&directory).unwrap();
    let mut errors = Vec::new();
    for (unit, f) in [("m", 1.0), ("mm", 1000.0)] {
        for (location, origin) in [("lokaal", [0.0, 0.0]), ("rd", [155_000.0, 463_000.0])] {
            let p = |x: f64, y: f64, z: f64| [(origin[0] + x) * f, (origin[1] + y) * f, z * f];
            let ground = [
                p(0.0, 0.0, 0.0),
                p(10.0, 0.0, 0.0),
                p(10.0, 10.0, 0.0),
                p(0.0, 10.0, 0.0),
                p(5.0, 5.0, centre),
            ];
            let design = [
                p(0.0, 0.0, level),
                p(10.0, 0.0, level),
                p(10.0, 10.0, level),
                p(0.0, 10.0, level),
            ];
            let mut doc = CadDocument::new();
            add_road(&mut doc, &design);
            if name == "snijding" {
                // This other survey's bounding box reaches the road but
                // its triangle is beyond the NE corner (x + y >= 21).
                add(
                    &mut doc,
                    mesh(&[p(9., 12., 3.), p(12., 9., 3.), p(12., 12., 3.)], &[[0, 1, 2]]),
                    "B-XX-OG-TRIANGULATIE-G",
                    &[("terrein", "Remote"), ("oi.height.v1.datum", "Yard")],
                );
            }
            add(
                &mut doc,
                mesh(&ground, &[[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]]),
                "B-XX-OG-TRIANGULATIE-G",
                &[("terrein", "Road survey"), ("oi.height.v1.datum", "Pier")],
            );
            let file = format!("grondlichaam-{name}-{unit}-{location}");
            let site = Site {
                origin_e: origin[0],
                origin_n: origin[1],
                absolute: true,
                ..Site::default()
            };
            let source = ifc::Source {
                doc: &doc,
                f,
                site: Some(&site),
                name: format!("{file}.dwg"),
                drawing: Default::default(),
            };
            let report = ifc::write(
                &source,
                &ifc::Options::default(),
                &directory.join(format!("{file}.ifc")),
            )
            .unwrap();
            assert_eq!(report.classes.get("IfcEarthworksFill"), Some(&1));
            if report.classes.get("IfcEarthworksCut").copied().unwrap_or(0) != expected.len() - 1 {
                errors.push(format!("{file}: onjuist aantal ontgravingen"));
            }
            let output = std::fs::read_to_string(directory.join(format!("{file}.ifc"))).unwrap();
            let volumes = volumes(&output);
            println!("{file}: {volumes:?} m³; verwacht {expected:?}");
            // De bestaande eigenschap bewaart drie decimalen; de Python-test
            // controleert de geschreven driehoeken zelf tot op 0,000001 m³.
            if volumes.len() != expected.len()
                || volumes
                    .iter()
                    .zip(expected)
                    .any(|(a, b)| (a - b).abs() > 0.0005)
            {
                errors.push(format!("{file}: {volumes:?}, verwacht {expected:?}"));
            }
            if name == "snijding" {
                // A cut must void the ground it actually intersects.
                check_cut_host(&output, "Road survey");
                // A second survey of the same patch makes that choice ambiguous.
                add(
                    &mut doc,
                    mesh(&[p(2., 2., 3.), p(4., 2., 3.), p(2., 4., 3.)], &[[0, 1, 2]]),
                    "B-XX-OG-TRIANGULATIE-G",
                    &[("terrein", "Second survey"), ("oi.height.v1.datum", "Pier")],
                );
                let src = ifc::Source { doc: &doc, f, site: Some(&site), name: file.clone(), drawing: Default::default() };
                let mut report = ifc::Report::default();
                let bytes = ifc::export(&src, &ifc::Options::default(), Vec::new(), &mut report).unwrap();
                assert!(report.skipped.keys().any(|s| s.contains("Proefvak")));
                assert!(report.classes.contains_key("IfcCourse"));
                assert!(!String::from_utf8(bytes).unwrap().contains("OpenInfra_Earthworks"));
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn earthworks_preserve_ground_peak() {
    check_earthworks("top", 1.0, 2.0, &[500.0 / 3.0]);
}

#[test]
fn earthworks_preserve_ground_valley() {
    check_earthworks("dal", -1.0, 2.0, &[700.0 / 3.0]);
}

#[test]
fn earthworks_split_crossing_surfaces() {
    check_earthworks("snijding", 1.0, 0.5, &[125.0 / 6.0, 25.0 / 6.0]);

    // Two adjacent surveys each cover half the road. Each 50 m² patch
    // needs a 1 m cut, linked to its own host. Neither may be counted twice.
    let mut doc = CadDocument::new();
    let road = [[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]];
    add_road(&mut doc, &road);
    let ground = road.map(|[x, y, _]| [x, y, 1.]);
    for (name, face) in [("South", [0, 1, 2]), ("North", [0, 2, 3])] {
        add(&mut doc, mesh(&face.map(|i| ground[i]), &[[0, 1, 2]]),
            "B-XX-OG-TRIANGULATIE-G", &[("terrein", name)]);
    }
    let src = ifc::Source { doc: &doc, f: 1., site: None, name: "Adjacent".into(), drawing: Default::default() };
    let mut report = ifc::Report::default();
    let bytes = ifc::export(&src, &ifc::Options::default(), Vec::new(), &mut report).unwrap();
    let output = String::from_utf8(bytes).unwrap();
    assert_eq!(report.classes.get("IfcEarthworksCut"), Some(&2));
    assert_eq!(output.matches("IFCRELVOIDSELEMENT(").count(), 2);
    check_cut_host(&output, "South");
    check_cut_host(&output, "North");
    assert_eq!(volumes(&output), [50., 50.]);
}

#[test]
fn a_gwsw_shaft_keeps_its_own_ground_level_when_exported_with_local_terrain() {
    let site = Site::default();
    let mut doc = CadDocument::new();
    add(
        &mut doc,
        EntityType::Circle(Circle::from_center_radius(Vector3::new(1., 1., 0.), 0.5)),
        "B-XX-RI-DWA_RIOOLPUT_INSPECTIEPUT-S",
        &[("maaiveldhoogte", "2.5"), ("hoogte_put", "1500")],
    );
    let export = |doc: &CadDocument| {
        let source = ifc::Source { doc, f: 1., site: Some(&site), name: "Pier.dwg".into(), drawing: Default::default() };
        let mut report = ifc::Report::default();
        let bytes = ifc::export(&source, &ifc::Options::default(), Vec::new(), &mut report).unwrap();
        let output = String::from_utf8(bytes).unwrap();
        assert!(output.contains("IFCEXTRUDEDAREASOLID("));
        let crs = output.lines().find(|line| line.contains("IFCPROJECTEDCRS(")).unwrap().to_string();
        (crs, report.height_warning)
    };
    let (crs, warning) = export(&doc);
    assert!(warning.is_none() && crs.contains(",'NAP',"), "{crs} {warning:?}");
    add(
        &mut doc,
        mesh(&[[0., 0., 1.], [10., 0., 1.], [0., 10., 1.]], &[[0, 1, 2]]),
        "B-XX-OG-TRIANGULATIE-G",
        &[("oi.height.v1.datum", "Pier")],
    );
    let (crs, warning) = export(&doc);
    assert!(!crs.contains("Pier") && !crs.contains("NAP"), "{crs}");
    assert!(warning.is_some_and(|s| s.contains("Pier") && s.contains("NAP")));
}

/// Give `handle` the identity record `oi.id` (and `oi.part`) Open Infra
/// stamps when it draws an object.
fn identify(doc: &mut CadDocument, handle: Handle, id: &str, part: u32) {
    let mut record = ExtendedDataRecord::new(open_infra::identity::APP);
    record.add_value(XDataValue::String(format!("oi.id={id}")));
    if part != 0 {
        record.add_value(XDataValue::String(format!("oi.part={part}")));
    }
    doc.get_entity_mut(handle).unwrap().common_mut().extended_data.upsert_record(record);
}

fn added(doc: &mut CadDocument, entity: EntityType, layer: &str, data: &[(&str, &str)]) -> Handle {
    add(doc, entity, layer, data);
    doc.model_space_entities().map(|e| e.common().handle).max_by_key(|h| h.value()).unwrap()
}

/// Export `doc` (only `only`, when given): the file and the report.
fn exported(doc: &CadDocument, only: Option<&[Handle]>) -> (String, ifc::Report) {
    let src = ifc::Source { doc, f: 1., site: None, name: "Deel".into(), drawing: Some(uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef)) };
    let options = ifc::Options { only: only.map(|h| h.iter().copied().collect()), ..ifc::Options::default() };
    let mut report = ifc::Report::default();
    let bytes = ifc::export(&src, &options, Vec::new(), &mut report).unwrap();
    (String::from_utf8(bytes).unwrap(), report)
}

/// The GlobalId of each product of `class`, by its name.
fn products(ifc: &str, class: &str) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::<String, Vec<String>>::new();
    for line in ifc.lines() {
        let Some((_, rest)) = line.split_once(&format!("={class}('")) else { continue };
        let (guid, rest) = rest.split_once('\'').unwrap();
        let name = rest.split('\'').nth(1).unwrap_or_default();
        out.entry(name.to_string()).or_default().push(guid.to_string());
    }
    out
}

/// A terrain in two tiles is one object. Exported alone, either tile is
/// that object with its GlobalId, as in the whole export. So it is for a
/// terrain from before identities, once the export has stamped it: then the
/// next export, of either tile, still names the same object.
#[test]
fn a_terrain_tile_exported_alone_keeps_its_terrain_global_id() {
    let tiles = |doc: &mut CadDocument| {
        let data = [("terrein", "Meting 3"), ("driehoeken", "2")];
        let a = added(doc, mesh(&[[0., 0., 1.], [10., 0., 1.], [10., 10., 1.]], &[[0, 1, 2]]), "B-XX-OG-TRIANGULATIE-G", &data);
        let b = added(doc, mesh(&[[0., 0., 1.], [10., 10., 1.], [0., 10., 1.]], &[[0, 1, 2]]), "B-XX-OG-TRIANGULATIE-G", &data);
        [a, b]
    };
    let mut doc = CadDocument::new();
    let [a, b] = tiles(&mut doc);
    identify(&mut doc, a, "6f0c1b8e-3f8a-4c55-9a3e-0d6e6f2b1a01", 0);
    identify(&mut doc, b, "6f0c1b8e-3f8a-4c55-9a3e-0d6e6f2b1a01", 1);
    let whole = products(&exported(&doc, None).0, "IFCGEOGRAPHICELEMENT");
    assert_eq!(whole["Meting 3"].len(), 1, "{whole:?}");
    for tile in [a, b] {
        assert_eq!(products(&exported(&doc, Some(&[tile])).0, "IFCGEOGRAPHICELEMENT"), whole, "tile {tile:?}");
    }

    let mut old = CadDocument::new();
    let [a, b] = tiles(&mut old);
    let (first, report) = exported(&old, Some(&[b]));
    let issued = products(&first, "IFCGEOGRAPHICELEMENT");
    for (handle, _, record) in report.identities {
        old.get_entity_mut(handle).unwrap().common_mut().extended_data.upsert_record(record);
    }
    assert_eq!(products(&exported(&old, None).0, "IFCGEOGRAPHICELEMENT"), issued);
    assert_eq!(products(&exported(&old, Some(&[a])).0, "IFCGEOGRAPHICELEMENT"), issued);
}

/// A corridor's design surface and a second one 0.25 m lower, another
/// object on the same road: each course keeps its GlobalId whether the
/// lower surface is exported with the rest or alone.
#[test]
fn a_design_surface_exported_alone_keeps_its_course_global_ids() {
    let mut doc = CadDocument::new();
    let mut axis = LwPolyline::new();
    for x in [0., 100.] {
        axis.add_point_with_bulge(Vector2::new(x, 0.), 0.);
    }
    add(&mut doc, EntityType::LwPolyline(axis), "N-XX-AM-AS-G", &[("as", "A2"), ("beginstation", "0.000")]);
    add(&mut doc, mesh(&[[-10., -20., 1.], [110., -20., 1.], [110., 20., 1.], [-10., 20., 1.]], &[[0, 1, 2], [0, 2, 3]]), "B-XX-OG-TRIANGULATIE-G", &[("terrein", "Terrein 1"), ("bron", "AHN")]);
    // The "weg" assembly 1 m above the ground: toe, shoulder, lane, axis,
    // lane, shoulder, toe.
    let profile = [(-8.0, 1.0), (-4.75, 1.86), (-3.25, 1.92), (0.0, 2.0), (3.25, 1.92), (4.75, 1.86), (8.0, 1.0)];
    let surface = |dz: f64| {
        let verts: Vec<[f64; 3]> = [0., 50., 100.].iter().flat_map(|x| profile.iter().map(move |(o, z)| [*x, -o, z + dz])).collect();
        let n = profile.len();
        let faces: Vec<[usize; 3]> = (0..2).flat_map(|s| (0..n - 1).flat_map(move |j| {
            let (a, b) = (s * n + j, (s + 1) * n + j);
            [[a, a + 1, b + 1], [a, b + 1, b]]
        })).collect();
        mesh(&verts, &faces)
    };
    let data = [("corridor", "Corridor A2"), ("as", "A2"), ("sjabloon", "weg")];
    let upper = added(&mut doc, surface(0.), "N-XX-OG-TRIANGULATIE-G", &data);
    let lower = added(&mut doc, surface(-0.25), "N-XX-OG-TRIANGULATIE-G", &data);
    identify(&mut doc, upper, "0b5e2a40-7c1d-4e8a-9f61-2d3c4b5a6e01", 0);
    identify(&mut doc, lower, "0b5e2a40-7c1d-4e8a-9f61-2d3c4b5a6e02", 0);
    for (j, (o, z)) in profile.iter().enumerate() {
        let layer = match j {
            0 | 6 => "N-XX-GW-TALUD_TEEN-G",
            1 | 5 => "N-XX-GR-GRAS_BERM-G",
            2 | 4 => "N-XX-VH-GESLOTENVERHARDING_ASFALT-G",
            _ => "N-XX-AM-AS-G",
        };
        let mut line = Polyline3D::new();
        for x in [0., 50., 100.] {
            line.add_vertex(Vector3::new(x, -o, *z));
        }
        add(&mut doc, EntityType::Polyline3D(line), layer, if j == 3 { &data[..] } else { &[] });
    }
    let courses = |ifc: &str| products(ifc, "IFCCOURSE");
    let whole = courses(&exported(&doc, None).0);
    let alone = courses(&exported(&doc, Some(&[lower])).0);
    let slopes = whole.get("Talud").or(whole.get("Slope"));
    assert!(slopes.is_some_and(|ids| ids.len() == 2), "{whole:?}");
    assert!(!alone.is_empty(), "{alone:?}");
    for (name, ids) in &alone {
        assert!(ids.iter().all(|id| whole[name].contains(id)), "{name}: {ids:?} not in {:?}", whole[name]);
    }
}

/// Two tiles of one terrain, each copied on its own (200 m east, 200 m
/// north): two copies, each its own product, beside the terrain itself.
/// The whole terrain copied in one go and turned (30° about a point 150 m
/// out) is one copy more, one product.
#[test]
fn tiles_copied_one_by_one_are_copies_of_their_own() {
    let mut doc = CadDocument::new();
    let data = [("terrein", "Meting 3"), ("driehoeken", "2")];
    let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
    let tile = |dx: f64, dy: f64, second: bool, turned: bool| {
        let pts = if second { [[0., 0., 1.], [10., 10., 1.], [0., 10., 1.]] } else { [[0., 0., 1.], [10., 0., 1.], [10., 10., 1.]] };
        mesh(&pts.map(|[x, y, z]| if turned { [150. + x * c - y * s, 150. + x * s + y * c, z] } else { [x + dx, y + dy, z] }), &[[0, 1, 2]])
    };
    let id = "6f0c1b8e-3f8a-4c55-9a3e-0d6e6f2b1a01";
    for (dx, dy, second, turned) in [(0., 0., false, false), (0., 0., true, false), (200., 0., false, false), (0., 200., true, false), (0., 0., false, true), (0., 0., true, true)] {
        let h = added(&mut doc, tile(dx, dy, second, turned), "B-XX-OG-TRIANGULATIE-G", &data);
        identify(&mut doc, h, id, second as u32);
    }
    let terrains = products(&exported(&doc, None).0, "IFCGEOGRAPHICELEMENT");
    assert_eq!(terrains["Meting 3"].len(), 4, "{terrains:?}");
}
