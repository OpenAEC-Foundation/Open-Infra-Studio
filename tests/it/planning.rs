use open_infra::gis::files;

#[test]
fn imro_preserves_repeated_value_type_pairs_texts_and_associations() {
    let data = files::gml(include_str!("../fixtures/planning/synthetic-imro.gml")).unwrap();
    let object = data
        .features
        .iter()
        .find(|f| f.props["id"] == "maten")
        .unwrap();
    let attributes = &object.props["imro_attributen"];
    let measures = attributes["maatvoeringInfo"].as_array().unwrap();
    assert_eq!(measures.len(), 2);
    assert_eq!(measures[0]["WaardeEnType"]["waarde"], "10");
    assert_eq!(
        measures[0]["WaardeEnType"]["waardeType"],
        "maximum bouwhoogte (m)"
    );
    assert_eq!(measures[1]["WaardeEnType"]["waarde"], "6");
    assert_eq!(
        measures[1]["WaardeEnType"]["waardeType"],
        "maximum goothoogte (m)"
    );
    let texts = attributes["verwijzingNaarTekstInfo"].as_array().unwrap();
    assert_eq!(texts.len(), 2);
    assert_eq!(
        texts[0]["TekstReferentie_BP"]["verwijzingNaarTekst"],
        "regels.html#artikel-3"
    );
    assert_eq!(texts[1]["TekstReferentie_BP"]["typeTekst"], "toelichting");
    assert_eq!(attributes["bestemmingsvlak"]["@xlink:href"], "#zone");
    assert!(attributes.get("geometrie").is_none());
    assert_eq!(object.lines.len(), 2);
}

#[test]
fn imro_rejects_excessively_nested_metadata() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let nested = format!(
        "{}value{}",
        "<imro:extra>".repeat(70),
        "</imro:extra>".repeat(70)
    );
    let xml = original.replace("<imro:naam>Wonen</imro:naam>", &nested);
    assert!(files::gml(&xml).unwrap_err().contains("attributen te diep"));
}

#[test]
fn local_file_roundtrip_keeps_skipped_object_warning() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let xml = original.replace("<imro:geometrie xlink:href=\"#polygon\"/>", "");
    let file = files::gml(&xml).unwrap();
    let data = open_infra::gis::planning::Data::from_file_data(&file).unwrap();
    assert!(!data.warnings.is_empty());
    assert!(file.fields().iter().all(|k| !k.starts_with("__imro_")));
}

#[test]
fn imro_import_preserves_nested_metadata_and_referenced_geometry() {
    let d = files::gml(include_str!("../fixtures/planning/synthetic-imro.gml")).unwrap();
    let plan = d
        .features
        .iter()
        .find(|f| f.props.get("naam").and_then(|v| v.as_str()) == Some("Synthetisch testplan"))
        .unwrap();
    assert_eq!(
        plan.props.get("planstatus").and_then(|v| v.as_str()),
        Some("vastgesteld")
    );
    let zone = d
        .features
        .iter()
        .find(|f| f.props.get("naam").and_then(|v| v.as_str()) == Some("Wonen"))
        .unwrap();
    assert_eq!(
        zone.lines.len(),
        2,
        "outer boundary and interior hole are resolved from xlink"
    );
}

#[test]
fn imro_rejects_external_missing_cyclic_references_and_ambiguous_crs() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    for (from, to) in [
        ("#polygon", "https://example.invalid/geometry"),
        ("#polygon", "#missing"),
        ("EPSG:28992", "unknown"),
    ] {
        assert!(files::gml(&original.replace(from, to)).is_err(), "{to}");
    }
    let cycle = original.replace(
        "<gml:Polygon gml:id=\"polygon\"",
        "<gml:Polygon xlink:href=\"#polygon\" gml:id=\"polygon\"",
    );
    assert!(files::gml(&cycle).is_err());
}

/// Real plans draw rounded corners and circles as three-point arcs
/// (NL.IMRO.0226.BPBuitengebied-VS02 holds 946): the building plane becomes
/// a ring of arcs and lines, and an object with a spline is left out alone.
#[test]
fn imro_reads_arcs_and_skips_only_the_object_it_cannot_draw() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let square = "<gml:LinearRing><gml:posList>100002 400002 100008 400002 100008 400008 100002 400008 100002 400002</gml:posList></gml:LinearRing>";
    let rounded = "<gml:Ring><gml:curveMember><gml:Curve><gml:segments>\
        <gml:LineStringSegment><gml:posList>100002 400002 100008 400002</gml:posList></gml:LineStringSegment>\
        <gml:Arc><gml:posList>100008 400002 100011 400005 100008 400008</gml:posList></gml:Arc>\
        <gml:LineStringSegment><gml:posList>100008 400008 100002 400008 100002 400002</gml:posList></gml:LineStringSegment>\
        </gml:segments></gml:Curve></gml:curveMember></gml:Ring>";
    assert!(original.contains(square));
    let data = files::gml(&original.replace(square, rounded)).unwrap();
    assert!(data.warnings.is_empty(), "{:?}", data.warnings);
    let bouw = data.features.iter().find(|f| f.props["id"] == "bouw").unwrap();
    let ring = &bouw.lines[0].0;
    assert_eq!(ring.first(), ring.last());
    let east = ring.iter().map(|p| p[0]).fold(f64::MIN, f64::max);
    assert!(east > 100011.0 - 0.01 && east <= 100011.0 + 1e-6, "{east}");
    assert!(ring.len() > 20);

    let spline = rounded.replace("gml:Arc", "gml:BSpline");
    let data = files::gml(&original.replace(square, &spline)).unwrap();
    assert!(data.features.iter().all(|f| f.props["id"] != "bouw"));
    assert!(data.features.iter().any(|f| f.props["id"] == "zone"));
    assert!(data.warnings.iter().any(|w| w.starts_with("bouw") && w.contains("BSpline")), "{:?}", data.warnings);
    assert_eq!(data.skipped, data.warnings.len(), "every warning is an object left out");
    assert_eq!(data.skipped, 1);
}

/// The arc structure of a real IMRO2008 plan: a circle of two arcs, an arc
/// closed by its chord, and a hole whose edge holds an arc. Every ring
/// closes on its first point and the hole stays with its plane.
#[test]
fn imro_fixture_with_real_arc_structure_reads_closed_rings_and_holes() {
    let data = files::gml(include_str!("../fixtures/planning/arcs-imro.gml")).unwrap();
    assert!(data.warnings.is_empty(), "{:?}", data.warnings);
    assert_eq!(data.crs.as_deref(), Some("EPSG:28992"));
    let rings = |id: &str| data.features.iter().find(|f| f.props["id"] == id).unwrap().lines.clone();
    for id in ["cirkel", "segment", "met-gat"] {
        for (ring, _) in rings(id) {
            assert_eq!(ring.first(), ring.last(), "{id}");
            assert!(ring.windows(2).all(|w| w[0] != w[1]), "{id}");
        }
    }
    let circle = &rings("cirkel")[0].0;
    assert!(circle.len() > 50);
    assert!(circle.iter().all(|p| ((p[0] - 100016.202).hypot(p[1] - 400037.729) - 5.0).abs() < 1e-6));
    let segment = &rings("segment")[0].0;
    assert!(segment.iter().all(|p| p[1] >= 400000.0 - 1e-9 && p[1] <= 400010.0 + 1e-9));
    assert!(segment.iter().any(|p| p[1] > 400010.0 - 0.01));
    let plane = rings("met-gat");
    assert_eq!(plane.len(), 2, "outer ring and hole");
    let east = plane[1].0.iter().map(|p| p[0]).fold(f64::MIN, f64::max);
    assert!(east > 100023.0 - 0.01 && east <= 100023.0 + 1e-6, "{east}");
}

/// A ring that ends on an arc by centre point closes on its exact first
/// point, though the computed end (6.1e-16, 10) misses it by rounding.
#[test]
fn imro_ring_closing_on_an_arc_by_centre_point_is_exact() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let square = "<gml:LinearRing><gml:posList>100002 400002 100008 400002 100008 400008 100002 400008 100002 400002</gml:posList></gml:LinearRing>";
    let quarter = "<gml:Ring><gml:curveMember><gml:Curve><gml:segments>\
        <gml:LineStringSegment><gml:posList>0 10 0 0 10 0</gml:posList></gml:LineStringSegment>\
        <gml:ArcByCenterPoint><gml:pos>0 0</gml:pos><gml:radius uom=\"m\">10</gml:radius><gml:startAngle uom=\"deg\">0</gml:startAngle><gml:endAngle uom=\"deg\">90</gml:endAngle></gml:ArcByCenterPoint>\
        </gml:segments></gml:Curve></gml:curveMember></gml:Ring>";
    let data = files::gml(&original.replace(square, quarter)).unwrap();
    assert!(data.warnings.is_empty(), "{:?}", data.warnings);
    let ring = &data.features.iter().find(|f| f.props["id"] == "bouw").unwrap().lines[0].0;
    assert_eq!((ring[0], *ring.last().unwrap()), ([0.0, 10.0], [0.0, 10.0]));
}

/// A broken reference refuses the file wherever it sits next to a part the
/// reader cannot draw.
#[test]
fn imro_unsupported_member_does_not_hide_a_dangling_reference() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let polygon = "<gml:Polygon srsName=\"EPSG:28992\"><gml:exterior><gml:LinearRing><gml:posList>100002 400002 100008 400002 100008 400008 100002 400008 100002 400002</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon>";
    assert!(original.contains(polygon));
    let spline = "<gml:surfaceMember><gml:Polygon><gml:exterior><gml:Ring><gml:curveMember><gml:Curve><gml:segments>\
        <gml:BSpline><gml:posList>100002 400002 100008 400002 100008 400008</gml:posList></gml:BSpline>\
        <gml:LineStringSegment><gml:posList>100008 400008 100002 400002</gml:posList></gml:LineStringSegment>\
        </gml:segments></gml:Curve></gml:curveMember></gml:Ring></gml:exterior></gml:Polygon></gml:surfaceMember>";
    let dangling = "<gml:surfaceMember xlink:href=\"#missing\"/>";
    let multi = |members: String| original.replace(polygon, &format!("<gml:MultiSurface srsName=\"EPSG:28992\">{members}</gml:MultiSurface>"));
    // The spline alone leaves out only its object.
    let data = files::gml(&multi(spline.to_string())).unwrap();
    assert!(data.features.iter().all(|f| f.props["id"] != "bouw"));
    assert!(data.warnings.iter().any(|w| w.starts_with("bouw")), "{:?}", data.warnings);
    for members in [format!("{spline}{dangling}"), format!("{dangling}{spline}")] {
        let error = files::gml(&multi(members.clone())).unwrap_err();
        assert!(error.contains("missing"), "{members}: {error}");
    }
}

/// A ring whose own ends are known must close, even with a spline between.
#[test]
fn imro_open_ring_around_a_spline_refuses_the_file() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let square = "<gml:LinearRing><gml:posList>100002 400002 100008 400002 100008 400008 100002 400008 100002 400002</gml:posList></gml:LinearRing>";
    let ring = |last: &str| format!("<gml:Ring><gml:curveMember><gml:Curve><gml:segments>\
        <gml:LineStringSegment><gml:posList>100002 400002 100008 400002</gml:posList></gml:LineStringSegment>\
        <gml:BSpline><gml:posList>100008 400002 100009 400005 100008 400008</gml:posList></gml:BSpline>\
        <gml:LineStringSegment><gml:posList>100008 400008 {last}</gml:posList></gml:LineStringSegment>\
        </gml:segments></gml:Curve></gml:curveMember></gml:Ring>");
    let closed = files::gml(&original.replace(square, &ring("100002 400002"))).unwrap();
    assert!(closed.warnings.iter().any(|w| w.starts_with("bouw")), "{:?}", closed.warnings);
    assert!(files::gml(&original.replace(square, &ring("100002 400008"))).is_err());
}

/// The plan's metadata reaches its objects even when its boundary cannot
/// be drawn.
#[test]
fn imro_plan_metadata_survives_an_undrawable_plan_boundary() {
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let boundary = "<gml:LinearRing><gml:posList>100000 400000 100020 400000 100020 400020 100000 400020 100000 400000</gml:posList></gml:LinearRing>";
    assert!(original.contains(boundary));
    let spline = "<gml:Ring><gml:curveMember><gml:Curve><gml:segments><gml:BSpline><gml:posList>100000 400000 100020 400010 100000 400000</gml:posList></gml:BSpline></gml:segments></gml:Curve></gml:curveMember></gml:Ring>";
    let data = files::gml(&original.replace(boundary, spline)).unwrap();
    assert!(data.features.iter().all(|f| f.props["featuretype"] != "Bestemmingsplangebied"));
    let zone = data.features.iter().find(|f| f.props["id"] == "zone").unwrap();
    assert_eq!(zone.props["plan_id"], "NL.IMRO.0000.synthetic-TEST");
    assert_eq!(zone.props["planstatus"], "vastgesteld");
}

/// A system chosen for the import stands in for a missing `srsName`; the
/// project's does not.
#[test]
fn imro_without_srs_name_reads_in_a_chosen_system_only() {
    use open_infra::gis::planning::gml::parse_in;
    let original = include_str!("../fixtures/planning/synthetic-imro.gml");
    let bare = original.replace(" srsName=\"urn:ogc:def:crs:EPSG::28992\"", "").replace(" srsName=\"EPSG:28992\"", "");
    assert!(!bare.contains("srsName"));
    assert!(parse_in(&bare, files::Source { chosen: None, fallback: Some("EPSG:28992") }).is_err());
    let data = parse_in(&bare, files::Source { chosen: Some("EPSG:28992"), fallback: None }).unwrap();
    assert_eq!(data.crs, "EPSG:28992");
}
