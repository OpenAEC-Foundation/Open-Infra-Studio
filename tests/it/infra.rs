use open_infra::library::infra::{self, connect, geometry, Placement};

use crate::dwg;

#[test]
fn surface_pattern_keeps_a_stable_entity_count_when_resized() {
    let item = infra::find("straatbaksteen-kf").unwrap();
    for length in [5.0, 12.0] {
        let mut p = Placement::default();
        p.values.insert("length".into(), length);
        let (_, es) = infra::host::entities(item, &p, 1.0).unwrap();
        assert_eq!(
            es.len(),
            2,
            "one boundary and one native hatch, independent of dimensions"
        );
    }
}

#[test]
fn every_status_and_component_has_a_valid_nlcs_layer() {
    use ocs_plugin_api::host::codec::CadDocument;

    for status in ["B", "N", "T", "V"] {
        for item in infra::catalog().unwrap() {
            let p = Placement {
                item: item.id.clone(),
                instance: "check".into(),
                status: status.into(),
                ..Default::default()
            };
            let (layers, es) = infra::host::entities(item, &p, 1.0).unwrap();
            assert_eq!(layers.len(), es.len());
            for layer in layers {
                assert_eq!(
                    open_infra::nlcs::parse_layer(&layer.name)
                        .unwrap()
                        .status
                        .code(),
                    status
                );
            }
            // A custom layer must preserve the primary's original role and
            // never turn profile components, hatches or symbols into extra work.
            let mut drawing = CadDocument::new();
            for mut part in es {
                part.common_mut().layer = "DESIGN".into();
                drawing.add_entity(part).unwrap();
            }
            let q = open_infra::hoeveelheden::compute(&drawing, 1., None);
            assert_eq!(q.entities, 1, "{}", item.id);
            assert_eq!(q.rows[0].status, status, "{}", item.id);
            assert_eq!(q.rows[0].quantity_unit, item.quantity_unit, "{}", item.id);
        }
    }
}

#[test]
fn tee_angle_and_profile_thickness_change_the_actual_output() {
    let mut p = Placement::default();
    p.values.insert("angle".into(), 45.0);
    let b = geometry::build(infra::find("t-stuk-pe75").unwrap(), &p).unwrap();
    let branch = b.ports.iter().find(|v| v.id == "branch").unwrap();
    assert!((branch.direction[0] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-8);
    let mut p = Placement::default();
    p.values.insert("layer_1".into(), 0.2);
    let b = geometry::build(infra::find("profiel-fietsstraat").unwrap(), &p).unwrap();
    if let geometry::Primitive::Poly { points, .. } = &b.parts[0].geometry {
        assert!((points[0][1] + 0.2).abs() < 1e-8);
    } else {
        panic!("profile boundary")
    }
}

#[test]
fn catalog_has_every_design_theme_and_valid_geometry() {
    let items = infra::catalog().unwrap();
    assert!(items.len() >= 60);
    for item in items {
        let built = geometry::build(item, &Placement::default())
            .unwrap_or_else(|e| panic!("{}: {e}", item.id));
        assert!(!built.parts.is_empty(), "{}", item.id);
        assert!(built.quantity.is_finite() && built.quantity >= 0.0);
        for part in &built.parts {
            let o = open_infra::nlcs::object(part.object_id).unwrap();
            assert!(open_infra::nlcs::element_allowed(o, &part.element));
        }
    }
    for theme in [
        "verharding",
        "banden",
        "riolering",
        "hemelwater",
        "nuts",
        "verlichting",
        "groen",
        "inrichting",
        "verkeer",
        "profielen",
        "annotatie",
    ] {
        assert!(items.iter().any(|i| i.category == theme), "missing {theme}");
    }
}

#[test]
fn connection_aligns_rotated_ports_and_rejects_diameter_or_system_mismatch() {
    let pipe = infra::find("persleiding-pe75").unwrap();
    let valve = infra::find("afsluiter-pe75").unwrap();
    let mut parent = Placement {
        at: [100.0, 200.0, 8.0],
        rotation: std::f64::consts::FRAC_PI_2,
        ..Default::default()
    };
    parent.values.insert("length".into(), 10.0);
    let target = geometry::build(pipe, &parent).unwrap();
    let child = connect::attach(valve, &Placement::default(), "in", &target, "out").unwrap();
    let placed = geometry::build(valve, &child).unwrap();
    let a = target.ports.iter().find(|p| p.id == "out").unwrap();
    let b = placed.ports.iter().find(|p| p.id == "in").unwrap();
    for k in 0..3 {
        assert!((a.at[k] - b.at[k]).abs() < 1e-8);
    }
    assert!((a.direction[0] + b.direction[0]).abs() < 1e-8);
    assert!((a.direction[1] + b.direction[1]).abs() < 1e-8);
    assert!(connect::attach(
        infra::find("afsluiter-pe63").unwrap(),
        &Placement::default(),
        "in",
        &target,
        "out"
    )
    .is_err());
    assert!(connect::attach(
        infra::find("waterleiding").unwrap(),
        &Placement::default(),
        "in",
        &target,
        "out"
    )
    .is_err());
}

#[test]
fn invalid_parameters_and_bow_tie_polygon_are_rejected() {
    let i = infra::find("opsluitband-150x250").unwrap();
    for (key, value) in [("width", f64::NAN), ("length", -1.0), ("typo", 1.0)] {
        let mut p = Placement::default();
        p.values.insert(key.into(), value);
        assert!(geometry::build(i, &p).is_err(), "{key}");
    }
    let p = Placement {
        path: vec![[0., 0.], [2., 2.], [0., 2.], [2., 0.]],
        ..Default::default()
    };
    assert!(geometry::build(infra::find("grasbeton-120").unwrap(), &p).is_err());
}

#[test]
fn area_and_slope_are_computed_from_actual_geometry() {
    use ocs_plugin_api::host::codec::{CadDocument, EntityType};

    let surface = Placement {
        item: "grasbeton-120".into(),
        instance: "surface".into(),
        path: vec![[0., 0.], [8., 0.], [8., 3.], [0., 3.]],
        ..Default::default()
    };
    let b = geometry::build(infra::find(&surface.item).unwrap(), &surface).unwrap();
    assert!((b.quantity - 24.0).abs() < 1e-8);
    let mut pipe = Placement {
        item: "persleiding-pe75".into(),
        instance: "pipe".into(),
        ..Default::default()
    };
    pipe.values.insert("length".into(), 20.0);
    pipe.values.insert("slope".into(), 0.005);
    let b = geometry::build(infra::find(&pipe.item).unwrap(), &pipe).unwrap();
    let end = b.ports.iter().find(|x| x.id == "out").unwrap();
    assert!((end.at[2] + 0.1).abs() < 1e-8);

    // Stretch the surface to 12 x 3 m and the sloped pipe to 30 m in plan
    // in native CAD. The old parameters and quantities are still attached.
    for (p, expected) in [(surface, (36., "m²")), (pipe, (30., "m"))] {
        let (_, es) = infra::host::entities(infra::find(&p.item).unwrap(), &p, 1000.).unwrap();
        let mut drawing = CadDocument::new();
        for mut part in es {
            match &mut part {
                EntityType::LwPolyline(poly) => {
                    for v in &mut poly.vertices {
                        v.location.x *= 1.5;
                    }
                }
                EntityType::Polyline3D(poly) => {
                    for v in &mut poly.vertices {
                        v.position.x *= 1.5;
                    }
                }
                _ => {}
            }
            part.common_mut().layer = "DESIGN".into();
            drawing.add_entity(part).unwrap();
        }
        let q = open_infra::hoeveelheden::compute(&drawing, 1000., None);
        assert_eq!(q.entities, 1);
        assert_eq!(q.rows[0].main(), expected);
        let report = infra::host::inspect(&drawing, Some(&p.instance), 1000.).unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0]["quantity"], expected.0);
        assert!(report[0]["ports"].as_array().unwrap().is_empty());
        assert!(report[0]["boundary"].as_array().unwrap().is_empty());
        assert!(!report[0]["warnings"].as_array().unwrap().is_empty());
    }
}

#[test]
fn regeneration_moves_children_and_refuses_occupied_ports_and_cycles() {
    use infra::{connect::resolve, Link};
    let mut parent = Placement {
        item: "persleiding-pe75".into(),
        instance: "main".into(),
        ..Default::default()
    };
    let child = Placement {
        item: "afsluiter-pe75".into(),
        instance: "valve".into(),
        link: Some(Link {
            instance: "main".into(),
            port: "out".into(),
            own_port: "in".into(),
        }),
        ..Default::default()
    };
    parent.values.insert("length".into(), 25.);
    let solved = resolve(&[parent.clone(), child.clone()]).unwrap();
    assert!((solved[1].at[0] - 25.).abs() < 1e-8);
    let mut duplicate = child.clone();
    duplicate.instance = "second".into();
    assert!(resolve(&[parent.clone(), child.clone(), duplicate]).is_err());
    parent.link = Some(Link {
        instance: "valve".into(),
        port: "out".into(),
        own_port: "in".into(),
    });
    assert!(resolve(&[parent, child]).is_err());
}

#[test]
fn metadata_roundtrip_and_drawing_units_preserve_quantities() {
    use ocs_plugin_api::host::codec::{CadDocument, EntityType, Line, Vector3};
    use open_infra::{bridge, hoeveelheden, ifc};

    const UTILITIES: &str = "RESEAUX";
    for factor in [1., 1000.] {
        let mut original = CadDocument::new();
        let mut renamed = CadDocument::new();
        let mut removal = CadDocument::new();
        // Two different pipes measured in metres and a valve counted in pieces.
        for (id, status, x) in [
            ("persleiding-pe75", "B", 187000.),
            ("waterleiding", "B", 187020.),
            ("afsluiter-pe75", "N", 187010.),
        ] {
            let mut p = Placement {
                item: id.into(),
                instance: id.into(),
                at: [x, 432000., 9.],
                discipline: "OI".into(),
                status: status.into(),
                ..Default::default()
            };
            if id == "waterleiding" {
                p.values.insert("length".into(), 7.);
            }
            let (_, es) = infra::host::entities(infra::find(id).unwrap(), &p, factor).unwrap();
            for mut e in es {
                original.add_entity(e.clone()).unwrap();
                if id == "persleiding-pe75" {
                    // A move to an explicit NLCS removal layer overrides the initial status.
                    e.common_mut().layer = "V-OI-RI-PERSLEIDING-G".into();
                    removal.add_entity(e.clone()).unwrap();
                }
                e.common_mut().layer = UTILITIES.into();
                renamed.add_entity(e).unwrap();
            }
        }

        // Provider fields can overlap library keys. These three survey lines
        // still contribute their own lengths and have no parametric placement.
        let item = bridge::object_data([("infra_item", "persleiding-pe75".into())]);
        let secondary = bridge::object_data([("infra_primary", "0".into())]);
        let primary = bridge::object_data([
            ("infra_primary", "1".into()),
            ("infra_quantity", "999".into()),
            ("infra_unit", "m".into()),
        ]);
        for (y, length, fields) in [(0., 3., item), (1., 5., secondary), (2., 7., primary)] {
            let mut line = EntityType::Line(Line::from_points(
                Vector3::new(0., y * factor, 0.),
                Vector3::new(length * factor, y * factor, 0.),
            ));
            line.common_mut().layer = UTILITIES.into();
            line.common_mut().extended_data.add_record(fields);
            renamed.add_entity(line).unwrap();
        }

        let renamed = dwg::reopen(renamed);
        let read = infra::host::scene(&renamed).unwrap();
        assert_eq!(read.len(), 3);
        let main = read.iter().find(|p| p.item == "persleiding-pe75").unwrap();
        assert_eq!(main.at, [187000., 432000., 9.]);
        let baseline = hoeveelheden::compute(&original, factor, None);
        let q = hoeveelheden::compute(&renamed, factor, None);
        assert_eq!(baseline.entities, 3);
        assert_eq!(q.entities, 6);
        assert!(q.rows.iter().all(|r| r.layer == UTILITIES));
        for quantities in [&baseline, &q] {
            let objects = hoeveelheden::per_object(quantities);
            assert_eq!(objects.len(), 3, "{objects:?}");
            for (name, status, measure) in [
                ("PERSLEIDING", "B", (10., "m")),
                ("WATER_TRANSPORTLEIDING", "B", (7., "m")),
                ("PERSLEIDING_HULPSTUK", "N", (1., "st")),
            ] {
                let row = objects.iter().find(|r| r.object == name).unwrap();
                assert_eq!(row.status, status);
                assert_eq!(row.discipline, "OI");
                assert_eq!(row.count, 1);
                assert_eq!(row.main(), measure);
            }
        }
        // The centre line and its two rendered edges are one pipe, even
        // after changing the layer and reopening the drawing.
        for doc in [&original, &renamed] {
            let only = doc
                .model_space_entities()
                .filter(|e| {
                    infra::host::data(e)
                        .get("infra_instance")
                        .map(String::as_str)
                        == Some("persleiding-pe75")
                })
                .map(|e| e.common().handle)
                .collect();
            let source = ifc::Source {
                doc,
                f: factor,
                site: None,
                name: "Utilities".into(),
                drawing: Default::default(),
            };
            let mut report = ifc::Report::default();
            let file = ifc::export(
                &source,
                &ifc::Options {
                    only: Some(only),
                    no_texts: true,
                },
                Vec::new(),
                &mut report,
            )
            .unwrap();
            assert_eq!(
                String::from_utf8(file)
                    .unwrap()
                    .matches("=IFCPIPESEGMENT(")
                    .count(),
                1
            );
        }
        let survey = q.rows.iter().find(|r| r.object.is_empty()).unwrap();
        assert_eq!(survey.count, 3);
        assert_eq!(survey.main(), (15., "m"));
        assert_eq!(infra::host::scene(&removal).unwrap()[0].status, "V");
        let removed = hoeveelheden::per_object(&hoeveelheden::compute(&removal, factor, None));
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].status, "V");
        assert_eq!(removed[0].main(), (10., "m"));
    }
}

#[test]
fn exploded_pipe_is_measured_as_two_lines_without_repeating_the_placement() {
    use ocs_plugin_api::host::codec::{CadDocument, EntityType};
    use open_infra::hoeveelheden;

    let pipe = infra::find("persleiding-pe75").unwrap();
    let placement = Placement {
        item: pipe.id.clone(),
        instance: "main".into(),
        path: vec![[0., 0.], [4., 0.], [4., 6.]],
        ..Default::default()
    };
    for factor in [1., 1000.] {
        let (_, parts) = infra::host::entities(pipe, &placement, factor).unwrap();
        let mut doc = CadDocument::new();
        let mut moved = CadDocument::new();
        let mut copied = CadDocument::new();
        let mut other_route = CadDocument::new();
        let replacement = Placement {
            at: [20., 5., 0.],
            ..placement.clone()
        };
        for part in infra::host::entities(pipe, &replacement, factor).unwrap().1 {
            other_route.add_entity(part).unwrap();
        }
        // The edges come first. A selection of loose lines without any
        // matching placement must still be measured as ordinary CAD work.
        for part in parts.iter().rev() {
            let axis = infra::host::data(part)["infra_primary"] == "1";
            if axis {
                assert_eq!(hoeveelheden::compute(&doc, factor, None).entities, 4);
            }
            // Open CAD Studio EXPLODE copies the polyline's XDATA onto every segment.
            for mut piece in part.explode().into_iter().rev() {
                assert!(matches!(piece, EntityType::Line(_)));
                piece.common_mut().layer = "RESEAUX".into();
                piece.common_mut().extended_data = part.common().extended_data.clone();
                if !axis {
                    other_route.add_entity(piece.clone()).unwrap();
                }
                doc.add_entity(piece.clone()).unwrap();
                copied.add_entity(piece.clone()).unwrap();
                piece.translate(ocs_plugin_api::host::codec::Vector3::new(
                    30. * factor,
                    30. * factor,
                    0.,
                ));
                copied.add_entity(piece.clone()).unwrap();
                moved.add_entity(piece).unwrap();
            }
        }
        let q = hoeveelheden::compute(&doc, factor, None);
        assert_eq!(q.entities, 2);
        assert_eq!(q.rows.iter().map(|r| r.length).sum::<f64>(), 10.);
        assert!(hoeveelheden::per_object(&q).is_empty());
        assert!(infra::host::scene(&doc).unwrap().is_empty());
        // Both centreline segments moved along with all four edges.
        // Their order in model space is the reverse of the route order.
        let q = hoeveelheden::compute(&moved, factor, None);
        assert_eq!(q.entities, 2);
        assert_eq!(q.rows.iter().map(|r| r.length).sum::<f64>(), 10.);
        // The copies have identical records and interleaved fragments.
        // Both complete centrelines contribute their full length once.
        let q = hoeveelheden::compute(&copied, factor, None);
        assert_eq!(q.entities, 4);
        assert_eq!(q.rows.iter().map(|r| r.length).sum::<f64>(), 20.);
        // A pipe with the same local ID on another route cannot absorb the
        // four independent segments. The two offsets together span 20 m.
        let q = hoeveelheden::compute(&other_route, factor, None);
        assert_eq!(q.entities, 5);
        let loose = q.rows.iter().find(|r| r.layer == "RESEAUX").unwrap();
        assert_eq!(loose.count, 4);
        assert!((loose.length - 20.).abs() < 1e-8);
    }
}

#[test]
fn curb_fits_surface_edge_and_an_unknown_level_is_not_a_nap_value() {
    let mut surface = Placement::default();
    surface.values.insert("length".into(), 8.);
    surface.values.insert("width".into(), 3.);
    let area = geometry::build(infra::find("grasbeton-120").unwrap(), &surface).unwrap();
    let curb = infra::find("opsluitband-150x250").unwrap();
    let p = connect::attach(curb, &Placement::default(), "in", &area, "edge-0").unwrap();
    let b = geometry::build(curb, &p).unwrap();
    assert!((b.quantity - 8.).abs() < 1e-8);
    assert!((p.at[1] + 0.075).abs() < 1e-8);
    let annotation =
        geometry::build(infra::find("hoogtepunt").unwrap(), &Placement::default()).unwrap();
    assert!(!annotation.elevation_known);
    assert!(annotation.warnings.iter().any(|w| w.contains("Hoogte")));
}
