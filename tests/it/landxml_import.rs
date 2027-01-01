use ocs_plugin_api::host::codec::{CadDocument, EntityType, Point};
use open_infra::{
    bridge,
    gis::site::DrawingScale,
    civiel::{api::Args, doorsnede, landmeten, landxml, terrein, uitwisseling, CivielOptions, Ctx},
};
use std::path::Path;
use std::sync::Arc;
use open_infra::civiel::levering::Choice;

use crate::import_drawing::Drawing;

use crate::dwg;

#[test]
fn partially_readable_landxml_names_what_it_skipped() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/landxml/partial.xml");
    let parsed = landxml::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!((parsed.points.len(), parsed.warnings.len()), (1, 1));
    assert_eq!((parsed.points[0].e, parsed.points[0].n, parsed.points[0].z), (100.0, 200.0, Some(5.0)));

    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target {
        sender: drawing.clone(),
        tab_id: 73003,
        unit_factor: 1.0,
        doc_path: None,
        writes: Default::default(),
    };
    let options = CivielOptions {
        point_labels: false,
        ..Default::default()
    };
    let progress = std::cell::RefCell::new(Vec::new());
    let result = bridge::with_command_context(target, None, None, || {
        landxml::import(&path, &options, &Choice::Default, &[], &|message| progress.borrow_mut().push(message))
    });

    assert!(drawing.unexpected.lock().unwrap().is_empty(), "{:?}", drawing.unexpected.lock().unwrap());
    assert_eq!(drawing.entities.lock().unwrap().len(), 3);
    assert_eq!(
        drawing
            .entities
            .lock()
            .unwrap()
            .iter()
            .filter(|entity| matches!(entity, EntityType::Point(_)))
            .count(),
        1
    );
    assert_eq!(*drawing.undo.lock().unwrap(), vec!["LandXML partial.xml"]);
    assert_eq!(*progress.borrow(), vec![open_infra::lang::tr("LandXML lezen…", "Reading LandXML…")]);
    assert_eq!(result.unwrap(), open_infra::lang::tr("partial.xml: 1 punten — 3 elementen. Let op: punten overgeslagen: bad (ongeldig getal 'bad'). Het coördinatenstelsel van het bestand is niet bekend.", "partial.xml: 1 points — 3 entities. Note: points skipped: bad (invalid number 'bad'). The coordinate system of the file is not known."));
}

#[test]
fn a_landxml_says_what_it_leaves_out_and_its_curves_survive_the_export() {
    let path = std::env::temp_dir().join(format!("ois-landxml-left-out-{}.xml", std::process::id()));
    let text = r#"<LandXML><Units><Metric linearUnit="meter"/></Units>
        <Surfaces>
          <Surface name="Ground"><SourceData><Boundaries><Boundary bndType="void"><PntList2D>5700005 420002 5700005 420006 5700012 420006 5700012 420002</PntList2D></Boundary></Boundaries></SourceData>
            <Definition surfType="TIN"><Pnts><P id="1">5700000 420000 1</P><P id="2">5700000 420010 1</P><P id="3">5700010 420000 1</P><P id="4">5700010 420010 1</P></Pnts>
            <Faces><F>1 2 3</F></Faces><Faces><F>2 4 3</F></Faces></Definition></Surface>
          <Surface name="Doubtful"><Definition surfType="TIN"><Pnts><P id="1">5700000 420000 1</P><P id="2">5700000 420010 1</P><P id="3">5700010 420000 1</P><P id="03">5700010 420000 101</P></Pnts>
            <Faces><F>1 2 3</F></Faces></Definition></Surface>
        </Surfaces>
        <Alignments>
          <Alignment name="Road"><CoordGeom>
            <Spiral length="10" radiusStart="INF" radiusEnd="100" rot="ccw"><Start>5700000 420000</Start><PI>5700000 420005</PI><End>5700000.167 420009.998</End></Spiral>
            <Line><Start>5700000.167 420009.998</Start><End>5700001.2 420020</End></Line></CoordGeom>
            <Profile name="P"><ProfAlign name="Design"><PVI>0 1</PVI><PVI>20 2</PVI></ProfAlign></Profile></Alignment>
          <Alignment name="Ramp"><CoordGeom>
            <Curve rot="ccw"><Start>5700000 420010</Start><Center>5700000 420000</Center><End>5699999.999 420010.0009</End></Curve>
            <Line><Start>5699999.999 420010.0009</Start><End>5699980 420010.0009</End></Line></CoordGeom></Alignment>
        </Alignments></LandXML>"#;
    std::fs::write(&path, text).unwrap();
    let given = landxml::parse(text).unwrap();
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 73010, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let options = CivielOptions::default();
    let (said, ctx) = bridge::with_command_context(target, None, None, || {
        (landxml::import(&path, &options, &Choice::Default, &[], &|_| {}).unwrap(), Ctx::new(&options).unwrap())
    });
    std::fs::remove_file(path).unwrap();
    for left_out in [open_infra::lang::tr("20,0 m²", "20.0 m²"), "Doubtful", "Design"] {
        assert!(said.contains(left_out), "{left_out}: {said}");
    }

    let mut doc = CadDocument::new();
    for e in drawing.entities.lock().unwrap().drain(..) {
        doc.add_entity(e).unwrap();
    }
    let doc = dwg::reopen(doc);
    let model = uitwisseling::gather_from(&ctx, &doc, &uitwisseling::Scope::everything(), &[], &mut uitwisseling::Ground::new(Box::new(|_| None)), &|_| {}).unwrap();
    let back = landxml::parse(&landxml::write(&model, &landxml::Stamp::now()).unwrap()).unwrap();
    assert_eq!((back.surfaces.len(), back.surfaces[0].1.len(), back.alignments.len()), (1, 2, 2));
    for alignment in &given.alignments {
        let again = back.alignments.iter().find(|a| a.name == alignment.name).unwrap();
        assert_eq!((again.segs.len(), again.spirals), (2, alignment.spirals), "{}: {:?}", alignment.name, again.segs);
        let (was, is) = (&alignment.segs[0], &again.segs[0]);
        assert!((is.length() - was.length()).abs() < 0.001 && (is.curvature(5.0) - was.curvature(5.0)).abs() < 1e-5, "{}: {was:?} came back as {is:?}", alignment.name);
    }
}

#[test]
fn an_alignment_from_another_system_keeps_its_id_and_is_never_exported_under_the_project_system() {
    let path = std::env::temp_dir().join(format!("ois-landxml-foreign-{}.xml", std::process::id()));
    std::fs::write(&path, r#"<LandXML><Units><Metric linearUnit="meter"/></Units><CoordinateSystem epsgCode="25833"/>
        <Alignments><Alignment name="BX" oID="BX-4711"><CoordGeom><Line><Start>5700050 420000</Start><End>5700050 420100</End></Line></CoordGeom></Alignment></Alignments></LandXML>"#).unwrap();
    let drawing = Arc::new(Drawing::default());
    let target = || bridge::Target { sender: drawing.clone(), tab_id: 73011, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let options = CivielOptions::default();
    bridge::with_command_context(target(), None, None, || landxml::import(&path, &options, &Choice::Default, &[], &|_| {})).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut doc = CadDocument::new();
    for e in drawing.entities.lock().unwrap().drain(..) {
        doc.add_entity(e).unwrap();
    }
    let doc = dwg::reopen(doc);
    for (code, its_own) in [("EPSG:25833", true), ("EPSG:25832", false)] {
        let site = open_infra::gis::site::Site { crs: code.into(), origin_e: 420000.0, origin_n: 5700000.0, ..Default::default() };
        let ctx = bridge::with_command_context(target(), Some(site), None, || Ctx::new(&options)).unwrap();
        let model = uitwisseling::gather_from(&ctx, &doc, &uitwisseling::Scope::everything(), &[], &mut uitwisseling::Ground::new(Box::new(|_| None)), &|_| {}).unwrap();
        let back = landxml::parse(&landxml::write(&model, &landxml::Stamp::now()).unwrap()).unwrap();
        assert_eq!((back.alignments[0].id.as_deref(), !back.stated_systems.is_empty()), (Some("BX-4711"), its_own), "{code}: {:?}", back.stated_systems);
    }
}

#[test]
fn a_landxml_in_another_system_lands_where_proj_puts_it() {
    let path = std::env::temp_dir().join(format!("ois-landxml-utm-{}.xml", std::process::id()));
    std::fs::write(&path, r#"<LandXML><Units><Metric linearUnit="meter"/></Units><CoordinateSystem epsgCode="26918"/>
        <CgPoints><CgPoint name="1">4511200 584900 5</CgPoint></CgPoints>
        <Alignments><Alignment name="axis"><CoordGeom><Curve rot="ccw"><Start>4511200 584900</Start><Center>4511300 584900</Center><End>4511300 585000</End></Curve></CoordGeom></Alignment></Alignments></LandXML>"#).unwrap();
    let true_scale = open_infra::gis::site::Site { crs: "EPSG:2263".into(), origin_e: 985800.0, origin_n: 211500.0, ..Default::default() };
    let drawn_as_metres = open_infra::gis::site::Site { drawing_scale: Some(DrawingScale::Legacy("EPSG:2263".into())), ..true_scale.clone() };
    for (site, metres_per_foot) in [(true_scale, 1200.0 / 3937.0), (drawn_as_metres, 1.0)] {
        let drawing = Arc::new(Drawing::default());
        let target = bridge::Target { sender: drawing.clone(), tab_id: 73008, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let options = CivielOptions { point_labels: false, ..Default::default() };
        let said = bridge::with_command_context(target, Some(site), None, || landxml::import(&path, &options, &Choice::Default, &[], &|_| {})).unwrap();
        assert!(said.contains("EPSG:26918 → EPSG:2263"), "{said}");
        let near = |drawn: [f64; 2], proj_feet: [f64; 2]| {
            let proj = proj_feet.map(|feet| feet * metres_per_foot);
            assert!((drawn[0] - proj[0]).hypot(drawn[1] - proj[1]) < 0.001, "{drawn:?} is not {proj:?}");
        };
        let entities = drawing.entities.lock().unwrap();
        let point = entities.iter().find_map(|e| if let EntityType::Point(p) = e { Some(p.location) } else { None }).unwrap();
        near([point.x, point.y], [985817.2914839016, 211564.68592815165]);
        let axis = entities.iter().find_map(|e| if let EntityType::LwPolyline(p) = e { Some(&p.vertices) } else { None }).unwrap();
        near([axis[0].location.x, axis[0].location.y], [985817.2914839016, 211564.68592815165]);
        let end = axis.last().unwrap().location;
        near([end.x, end.y], [986149.1933599461, 211889.110063317]);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_landxml_that_states_the_wrong_system_is_read_in_the_one_the_user_gives() {
    let path = std::env::temp_dir().join(format!("ois-landxml-overruled-{}.xml", std::process::id()));
    std::fs::write(&path, r#"<LandXML><Units><Metric linearUnit="meter"/></Units><CoordinateSystem epsgCode="31370"/>
        <CgPoints><CgPoint name="1">425000 105000 5</CgPoint></CgPoints></LandXML>"#).unwrap();
    let site = open_infra::gis::site::Site { crs: "EPSG:28992".into(), origin_e: 105000.0, origin_n: 425000.0, ..Default::default() };
    let base = CivielOptions { point_labels: false, ..Default::default() };
    let import = |typed: &str| {
        let drawing = Arc::new(Drawing::default());
        let target = bridge::Target { sender: drawing.clone(), tab_id: 73009, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let options = Args::parse(typed).file_options(&base, "overruled.xml", &[]).unwrap();
        let said = bridge::with_command_context(target, Some(site.clone()), None, || landxml::import(&path, &options, &Choice::Default, &[], &|_| {})).unwrap();
        let entities = drawing.entities.lock().unwrap();
        let at = entities.iter().find_map(|e| if let EntityType::Point(p) = e { Some([p.location.x, p.location.y]) } else { None }).unwrap();
        (at, said)
    };
    let (stated, says_how_to_overrule) = import("overruled.xml");
    let (given, _) = import("overruled.xml EPSG:28992");
    std::fs::remove_file(&path).unwrap();
    assert!(stated != [105000.0, 425000.0] && says_how_to_overrule.contains(open_infra::lang::tr("CIV_LANDXML <bestand> EPSG:code", "CIV_LANDXML <file> EPSG:code")), "{stated:?} {says_how_to_overrule}");
    assert_eq!(given, [105000.0, 425000.0]);
}

#[test]
fn an_unnumbered_xy_observation_does_not_make_a_hole_in_the_terrain_after_reopening() {
    let path = std::env::temp_dir().join(format!("ois-kerb-{}.csv", std::process::id()));
    std::fs::write(&path, concat!(
        "1,105000,425000,1,BM\n2,105010,425000,2,BM\n3,105000,425010,3,BM\n",
        ",105003,425003,,KERB\n,105000,424990,1.25,\n"
    )).unwrap();
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target {
        sender: drawing.clone(),
        tab_id: 73006,
        unit_factor: 1.0,
        doc_path: None,
        writes: Default::default(),
    };
    let options = CivielOptions { format: landmeten::Format::Penzd, ..Default::default() };
    let ctx = bridge::with_command_context(target, None, None, || {
        landmeten::import(&path, &options).unwrap();
        Ctx::new(&options).unwrap()
    });
    std::fs::remove_file(path).unwrap();
    let mut doc = CadDocument::new();
    for mut e in drawing.entities.lock().unwrap().drain(..) {
        if let EntityType::Point(point) = &mut e {
            if point.location.y == 424990. {
                assert_eq!(point.location.z, 1.25);
                point.location.z = 0.;
            }
        }
        doc.add_entity(e).unwrap();
    }
    let doc = dwg::reopen(doc);
    let points = landmeten::collect(&doc, &ctx, &Default::default());
    assert_eq!(points.len(), 5);
    let csv = landmeten::write(&points, landmeten::Format::Enzd);
    assert!(csv.lines().any(|row| row == "105000.000,424990.000,0.000,"), "{csv}");
    assert!(csv.lines().any(|row| row == "105003.000,425003.000,,KERB"), "{csv}");
    let tin = terrain_from_observations(doc, 73007, 1.0, &options);
    assert_eq!(tin.height([105000., 424990.]), Some(0.));
    let height = tin.height([105003., 425003.]).unwrap();
    assert!((height - 1.9).abs() < 1e-8, "terrain at kerb is {height} m");
}

#[test]
fn a_survey_in_feet_keeps_unknown_and_zero_heights_distinct_on_a_renamed_layer() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/landxml/survey-feet.xml");
    check_survey(|options| { landxml::import(&path, options, &Choice::Default, &[], &|_| {}).unwrap(); });

    for (profile, number, field) in [
        ("ri-ninigret-2018", "ID", "Elevation_m"),
        ("bro-gmw-ground", "bro_id", "ground_level_position"),
    ] {
        let rows: Vec<_> = [
            ("A", 0.0, 0.0, Some(0.0)), ("B", 3.048, 0.0, Some(0.3048)),
            ("C", 0.0, 3.048, Some(0.6096)), ("D", 0.6096, 0.6096, None),
        ].into_iter().map(|(id, x, y, z)| serde_json::json!({
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [x, y, 42.0]},
            "properties": {(number): id, (field): z, "local_vertical_reference_point": "NAP", "z": -555}
        })).collect();
        let path = std::env::temp_dir().join(format!("oi-survey-{}-{profile}.geojson", std::process::id()));
        std::fs::write(&path, serde_json::json!({"type": "FeatureCollection", "features": rows}).to_string()).unwrap();
        check_survey(|_| {
            let site = open_infra::gis::site::Site { origin_e: 0.0, origin_n: 0.0, ..Default::default() };
            open_infra::bestand::import_described(&site, &path, Some("EPSG:28992"), Some(profile), &|_| {}).unwrap();
        });
        std::fs::remove_file(path).unwrap();
    }
}

fn check_survey(import: impl FnOnce(&CivielOptions)) {
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target {
        sender: drawing.clone(),
        tab_id: 73004,
        unit_factor: 1000.0,
        doc_path: None,
        writes: Default::default(),
    };
    let options = CivielOptions::default();
    let ctx = bridge::with_command_context(target, None, None, || {
        import(&options);
        Ctx::new(&options).unwrap()
    });

    let mut doc = CadDocument::new();
    for mut e in drawing.entities.lock().unwrap().drain(..) {
        if !matches!(e, EntityType::Text(_)) {
            e.common_mut().layer = "Survey".into();
        }
        doc.add_entity(e).unwrap();
    }
    let mut legacy = Point::from_coords(-3048.0, 0.0, 0.0);
    legacy.common.layer = "B-OG-HOOGTEPUNT-S".into();
    doc.add_entity(EntityType::Point(legacy)).unwrap();
    let mut doc = dwg::reopen(doc);

    use open_infra::lang::tr;
    let mut labels: Vec<_> = doc
        .model_space_entities()
        .filter_map(|e| match e {
            EntityType::Text(t) => Some(t.value.as_str()),
            _ => None,
        })
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, [tr("+0,00", "+0.00"), tr("+0,30", "+0.30"), tr("+0,61", "+0.61"), "A", "B", "C", "D"]);

    let check_terrain = |tin: terrein::Tin| {
        let z = tin.height([609.6, 609.6]).unwrap();
        assert!((z - 182.88).abs() < 1e-6, "terrain at D is {z} mm");
        assert_eq!(tin.height([-3048.0, 0.0]), Some(0.0));
        assert_eq!(tin.points.len(), 4);
    };
    let selected = doc
        .model_space_entities()
        .filter(|e| matches!(e, EntityType::Point(_)))
        .map(|e| e.common().handle)
        .collect();
    check_terrain(terrein::Tin::build(&terrein::points_from(&doc, &selected), 0.0, 1.0).unwrap());

    let mut unrelated = Point::from_coords(300.0, 500.0, 8000.0);
    unrelated.common.layer = "Survey".into();
    unrelated.common.extended_data.add_record(bridge::object_data([("puntnummer", "X".into())]));
    doc.add_entity(EntityType::Point(unrelated)).unwrap();
    let mut ground = uitwisseling::Ground::new(Box::new(|_| None));
    let model = uitwisseling::gather_from(&ctx, &doc, &uitwisseling::Scope::everything(), &[], &mut ground, &|_| {}).unwrap();
    let file = landxml::write(&model, &landxml::Stamp::now()).unwrap();
    let points = landxml::parse(&file).unwrap().points;
    assert_eq!(points.len(), 5);
    let point = |name: &str| points.iter().find(|p| p.name == name).unwrap();
    assert_eq!(point("A").z, Some(0.0));
    assert_eq!((point("B").e, point("B").n, point("B").z), (3.048, 0.0, Some(0.3048)));
    assert_eq!((point("C").e, point("C").n, point("C").z), (0.0, 3.048, Some(0.6096)));
    assert_eq!((point("D").e, point("D").n, point("D").z), (0.6096, 0.6096, None));
    assert!(points.iter().any(|p| p.e == -3.048 && p.z == Some(0.0)));

    let csv = landmeten::write(&model.points, landmeten::Format::Penzd);
    let restored = landmeten::parse(&csv, landmeten::Format::Penzd).unwrap();
    assert_eq!(restored.points.iter().find(|p| p.name == "A").unwrap().z, Some(0.0));
    assert_eq!(restored.points.iter().find(|p| p.name == "D").unwrap().z, None);
    let mut numeric = model.points.iter().find(|p| p.name == "D").unwrap().clone();
    numeric.name = "105".into();
    numeric.code = "KERB".into();
    let csv = landmeten::write(&[numeric], landmeten::Format::Auto);
    let auto = landmeten::parse(&csv, landmeten::Format::Auto).unwrap();
    let p = &auto.points[0];
    assert_eq!((p.name.as_str(), p.e, p.n, p.z, p.code.as_str()), ("105", 0.610, 0.610, None, "KERB"));
    let auto = landmeten::parse("155000,463000,1.25,,\n", landmeten::Format::Auto).unwrap();
    let p = &auto.points[0];
    assert_eq!((p.e, p.n, p.z), (155000., 463000., Some(1.25)));
    let numbered = landmeten::parse("104,155000,463000,1.25,BM\n105,155003,463004,,\n", landmeten::Format::Auto).unwrap();
    let p = &numbered.points[1];
    assert_eq!((p.name.as_str(), p.e, p.n, p.z), ("105", 155003., 463004., None));
    for file in [
        "puntnr,X,Y,Z,code\n104,155000,463000,,\n",
        "\u{feff}# survey\nPoint Number;Northing;Easting;Elevation;Description\n104;463000;155000;;\n",
        "P,N,E,Z,D\n104,463000,155000,,\n",
    ] {
        let auto = landmeten::parse(file, landmeten::Format::Auto).unwrap();
        assert_eq!(landmeten::write(&auto.points, landmeten::Format::Penzd).trim(), "104,155000.000,463000.000,,");
    }
    let auto = landmeten::parse("X,Y,Z,code\n507000,100000,1.25,12\n", landmeten::Format::Auto).unwrap();
    assert_eq!(landmeten::write(&auto.points, landmeten::Format::Enzd).trim(), "507000.000,100000.000,1.250,12");
    for (file, expected) in [
        ("N,X,Y,Z,code\n104,155000,463000,1.25,BM\n", "104,155000.000,463000.000,1.250,BM"),
        ("N,X,Z,code\n463000,155000,1.25,104\n", "1,155000.000,463000.000,1.250,104"),
        ("Point Number\tX\tY\tZ\tCode\n\t155000\t463000\t1.25\tBM\n", ",155000.000,463000.000,1.250,BM"),
    ] {
        let auto = landmeten::parse(file, landmeten::Format::Auto).unwrap();
        assert_eq!(landmeten::write(&auto.points, landmeten::Format::Penzd).trim(), expected);
    }
    let chosen = landmeten::parse("P,N,E,Z,D\n104,155000,463000,,\n", landmeten::Format::Penzd).unwrap();
    assert_eq!((chosen.points[0].e, chosen.points[0].n), (155000., 463000.));
    let cuts = doorsnede::cuttables_in(&doc, ctx.f);
    assert_eq!(cuts.len(), 3);
    assert!(cuts.iter().any(|p| p.label == "A" && p.kind == doorsnede::Kind::Survey(0.0)));
    assert!(cuts.iter().any(|p| p.label == "B" && p.kind == doorsnede::Kind::Survey(0.3048)));

    let source = open_infra::ifc::Source {
        doc: &doc,
        f: ctx.f,
        site: None,
        name: "Survey".into(),
        drawing: Default::default(),
    };
    let file = open_infra::ifc::export(&source, &Default::default(), Vec::new(), &mut Default::default()).unwrap();
    let ifc = String::from_utf8(file).unwrap();
    assert!(ifc.contains("IFCCARTESIANPOINT((0.6096,0.6096))"));
    assert!(ifc.contains("IFCCARTESIANPOINT((3.048,0.,0.3048))"));

    check_terrain(terrain_from_observations(doc, 73005, ctx.f, &options));
}

fn terrain_from_observations(doc: CadDocument, tab_id: u64, unit_factor: f64, options: &CivielOptions) -> terrein::Tin {
    let reopened = Arc::new(Drawing::with_tables(tab_id, doc));
    let target = bridge::Target {
        sender: reopened.clone(),
        tab_id,
        unit_factor,
        doc_path: None,
        writes: Default::default(),
    };
    bridge::with_command_context(target, None, None, || terrein::create(options, terrein::TinSource::Points, false, &Choice::Default, &|_| {})).unwrap();
    let mut output = CadDocument::new();
    for e in reopened.entities.lock().unwrap().drain(..) {
        output.add_entity(e).unwrap();
    }
    open_infra::civiel::levering::surface(&output, 'B', open_infra::civiel::levering::Scope::All).unwrap().unwrap().tin
}

#[test]
fn a_local_height_reference_survives_dwg_and_never_turns_into_the_site_datum() {
    let drawing = Arc::new(Drawing::default());
    let options = CivielOptions::default();
    let source = include_str!("../fixtures/landxml/survey-feet.xml");
    let mut doc = CadDocument::new();
    let mut first = uitwisseling::Scope { all: false, selection: Default::default() };
    for (i, datum) in ["Yard &amp; quay", "Pier"].into_iter().enumerate() {
        let path = std::env::temp_dir().join(format!("ois-yard-{}.xml", std::process::id()));
        let survey = source.replace("<CgPoints>", &format!(
            r#"<CoordinateSystem verticalDatum="{datum}" verticalCoordinateSystemName="{datum} heights"/><CgPoints>"#
        ));
        let z = i * 10;
        let mesh = format!(r#"<Surfaces><Surface name="Ground"><Definition surfType="TIN">
            <Pnts><P id="1">0 0 {z}</P><P id="2">0 10 {z}</P><P id="3">10 0 {z}</P></Pnts>
            <Faces><F>1 2 3</F></Faces></Definition></Surface></Surfaces></LandXML>"#);
        std::fs::write(&path, survey.replace("</LandXML>", &mesh)).unwrap();
        let target = bridge::Target {
            sender: drawing.clone(), tab_id: 73008 + i as u64, unit_factor: 1000.,
            doc_path: None, writes: Default::default(),
        };
        bridge::with_command_context(target, None, None, || landxml::import(&path, &options, &Choice::Default, &[], &|_| {})).unwrap();
        std::fs::remove_file(path).unwrap();
        for e in drawing.entities.lock().unwrap().drain(..) {
            let handle = doc.add_entity(e).unwrap();
            if i == 0 {
                first.selection.insert(handle);
            }
        }
    }
    let doc = dwg::reopen(doc);
    let mut ctx = Ctx { f: 1000., k: 100., site: Some(Default::default()), opt: options.clone() };
    let export = |ctx: &Ctx, scope: &uitwisseling::Scope| {
        let mut ground = uitwisseling::Ground::new(Box::new(|_| None));
        let model = uitwisseling::gather_from(ctx, &doc, scope, &[], &mut ground, &|_| {}).unwrap();
        landxml::write(&model, &landxml::Stamp::now()).unwrap()
    };
    let selected = export(&ctx, &first);
    let symbols = doc.model_space_entities()
        .filter(|e| matches!(e, EntityType::Point(_) | EntityType::Line(_)) && first.selection.contains(&e.common().handle))
        .map(|e| e.common().handle).collect();
    assert_eq!(terrein::points_from(&doc, &symbols).len(), 3);
    assert!(selected.contains(r#"verticalDatum="Yard &amp; quay""#), "{selected}");
    assert!(selected.contains(r#"verticalCoordinateSystemName="Yard &amp; quay heights""#));
    assert!(selected.contains(r#"epsgCode="28992""#));
    let both = export(&ctx, &uitwisseling::Scope::everything());
    assert!(!both.contains("verticalDatum=") && !both.contains("verticalCoordinateSystemName="), "{both}");
    let exchange = landxml::parse(&both).unwrap();
    assert_eq!((exchange.points.len(), exchange.surfaces.len()), (8, 2));
    let ifc = |only| {
        let src = open_infra::ifc::Source { doc: &doc, f: ctx.f, site: ctx.site.as_ref(), name: "Quay".into(), drawing: Default::default() };
        let opt = open_infra::ifc::Options { only, ..Default::default() };
        let mut report = Default::default();
        let bytes = open_infra::ifc::export(&src, &opt, Vec::new(), &mut report).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches(".TERRAIN.").count(), if opt.only.is_some() { 1 } else { 2 });
        assert_eq!(report.height_warning.is_some(), opt.only.is_none());
        text.lines().find(|line| line.contains("IFCPROJECTEDCRS(")).unwrap().to_owned()
    };
    let selected = ifc(Some(first.selection.clone()));
    assert!(selected.contains(",'Yard & quay',"), "{selected}");
    let mixed = ifc(None);
    assert!(mixed.contains("'EPSG:28992'") && !mixed.contains("EPSG:5709") && !mixed.contains("Yard") && !mixed.contains("Pier"), "{mixed}");
    let mut ground = open_infra::civiel::Maaiveld::find(&ctx, &doc).unwrap();
    let height = ground.height([500.0, 500.0], ctx.f).unwrap();
    assert!(height > 1.0, "the Pier survey (10 ft) lies on top of the Yard survey (0): {height}");
    ground.confirm().unwrap();
    ctx.site = None;
    assert!(export(&ctx, &first).contains(r#"verticalDatum="Yard &amp; quay""#));

    let output = Arc::new(Drawing::with_tables(73010, doc));
    let target = bridge::Target {
        sender: output.clone(), tab_id: 73010, unit_factor: 1000.,
        doc_path: None, writes: Default::default(),
    };
    let error = bridge::with_command_context(target, None, None, || {
        terrein::create(&options, terrein::TinSource::Points, false, &Choice::Default, &|_| {})
    }).unwrap_err();
    assert!(error.contains("Yard & quay") && error.contains("Pier"), "{error}");
    assert!(output.entities.lock().unwrap().is_empty());
}

#[test]
fn the_import_dialog_says_where_each_overlapping_surface_will_lie() {
    let dir = std::env::temp_dir().join(format!("ois-dialog-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let surface = |name: &str, x0: f64, z: f64, date: &str| format!(
        r#"<Surface name="{name}"><Definition surfType="TIN"><Pnts><P id="1">0 {x0} {z}</P><P id="2">0 {x1} {z}</P><P id="3">20 {x0} {z}</P></Pnts>
        <Faces><F>1 2 3</F></Faces></Definition><Feature name="OpenInfra"><Property label="surveyDate" value="{date}"/></Feature></Surface>"#,
        x1 = x0 + 20.0
    );
    let file = |name: &str, surfaces: &[String]| {
        let path = dir.join(name);
        std::fs::write(&path, format!(
            r#"<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2"><Units><Metric linearUnit="meter"/></Units>
            <CoordinateSystem verticalDatum="NAP"/><Surfaces>{}</Surfaces></LandXML>"#,
            surfaces.join("")
        )).unwrap();
        path
    };
    let first = file("first.xml", &[surface("Meting 2024", 0.0, 1.0, "2024-01-01")]);
    let second = file("second.xml", &[surface("Oud 2023", 0.0, 2.0, "2023-01-01"), surface("Elders 2025", 100.0, 3.0, "2025-01-01")]);
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 73011, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let options = CivielOptions::default();
    let candidates = bridge::with_command_context(target.clone(), None, None, || {
        landxml::import(&first, &options, &Choice::Default, &[], &|_| {}).unwrap();
        landxml::revision_candidates(&second, &options)
    });
    let [c] = candidates.as_slice() else { panic!("{candidates:?}") };
    assert!(c.label.contains("Meting 2024"), "{c:?}");
    assert_eq!(c.incoming, vec![("Oud 2023".to_owned(), false)], "{c:?}");
    bridge::with_command_context(target, None, None, || landxml::import(&second, &options, &Choice::Default, &[], &|_| {})).unwrap();
    let order = |name: &str| -> f64 {
        let entities = drawing.entities.lock().unwrap();
        let data = |e: &EntityType| -> Vec<String> {
            e.common().extended_data.get_record(bridge::XDATA_APP).map(|r| r.values.iter().filter_map(|v| match v {
                ocs_plugin_api::host::XDataValue::String(s) => Some(s.clone()),
                _ => None,
            }).collect()).unwrap_or_default()
        };
        let values = entities.iter().filter(|e| matches!(e, EntityType::Mesh(_))).map(data).find(|d| d.iter().any(|v| *v == format!("terrein={name}"))).unwrap();
        values.iter().find_map(|v| v.strip_prefix("oi.terrain.v1.order=")).unwrap().parse().unwrap()
    };
    assert!(order("Oud 2023") < order("Meting 2024"));
    std::fs::remove_dir_all(dir).unwrap();
}
