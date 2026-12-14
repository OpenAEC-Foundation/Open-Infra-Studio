//! Grondlichamen via dezelfde IFC-export als GIS_IFC en CIV_IFC.
use std::path::Path;

use ocs_plugin_api::host::codec::{
    entities::{Mesh, MeshFace},
    CadDocument, Circle, EntityType, LwPolyline, Vector2, Vector3,
};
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
