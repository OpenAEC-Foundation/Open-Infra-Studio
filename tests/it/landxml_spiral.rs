use std::time::Duration;

use open_infra::civiel::as_profiel::{Alignment, Seg};
use open_infra::civiel::landxml;
use open_infra::civiel::uitwisseling::{Axis, Model};

const SPIRAL: &str = r#"<?xml version="1.0"?>
<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
  <CgPoints><CgPoint name="1">0 0</CgPoint></CgPoints>
  <Alignments><Alignment name="as"><CoordGeom>
    <Spiral length="30" radiusStart="INF" radiusEnd="200" rot="cw"><Start>50 150</Start><PI>60 150</PI><End>79.98313 150.74970</End></Spiral>
  </CoordGeom></Alignment></Alignments>
</LandXML>"#;

fn draw_within_10_s(text: String) -> Option<usize> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let x = landxml::parse(&text).unwrap();
        let n = x.alignments.iter().map(|a| {
            let al = Alignment { name: a.name.clone(), start: a.start, segs: a.segs.clone() };
            al.to_polyline_data(0.001).0.vertices.len()
        });
        let _ = send.send(n.sum());
    });
    receive.recv_timeout(Duration::from_secs(10)).ok()
}

#[test]
fn a_normal_spiral_still_draws() {
    let n = draw_within_10_s(SPIRAL.into()).expect("no answer within 10 s");
    assert!((2..100).contains(&n), "{n} vertices");
}

#[test]
fn a_spiral_turning_more_than_a_full_circle_is_skipped_with_a_warning() {
    for (from, to) in [
        ("length=\"30\"", "length=\"1e9\""),
        ("radiusEnd=\"200\"", "radiusEnd=\"0.002\""),
        ("radiusStart=\"INF\"", "radiusStart=\"0.001\""),
    ] {
        let text = SPIRAL.replace(from, to);
        assert_ne!(text, SPIRAL, "{from}");
        let x = landxml::parse(&text).unwrap();
        assert!(x.alignments.is_empty() && x.warnings.iter().any(|w| w.contains(open_infra::lang::tr("as as overgeslagen", "alignment as skipped"))), "{to}: {:?}", x.warnings);
    }
}

#[test]
fn an_s_curve_within_a_full_turn_still_draws() {
    let text = SPIRAL.replace(
        r#"<Spiral length="30" radiusStart="INF" radiusEnd="200" rot="cw"><Start>50 150</Start><PI>60 150</PI><End>79.98313 150.74970</End></Spiral>"#,
        r#"<Spiral length="300" radiusStart="80" radiusEnd="-40" rot="ccw"><Start>0 0</Start><PI>0 232.687194806618</PI><End>16.477943323296 237.860415321541</End></Spiral>"#,
    );
    assert_ne!(text, SPIRAL);
    let x = landxml::parse(&text).unwrap();
    assert!(x.alignments.len() == 1 && x.warnings.is_empty(), "{:?}", x.warnings);
    let a = &x.alignments[0];
    let line = Alignment { name: a.name.clone(), start: a.start, segs: a.segs.clone() }.to_polyline_data(0.001).0;
    assert!((2..1000).contains(&line.vertices.len()), "{} vertices", line.vertices.len());
    let end = line.vertices[line.vertices.len() - 1].location;
    assert!((end.x - 237.860415321541).abs() < 1e-3 && (end.y - 16.477943323296).abs() < 1e-3, "{} {}", end.x, end.y);
}

#[test]
fn a_long_spiral_gives_an_answer_within_10_s() {
    let text = SPIRAL.replace("length=\"30\"", "length=\"1e9\"").replace("radiusEnd=\"200\"", "radiusEnd=\"1\"");
    assert!(draw_within_10_s(text).is_some(), "no answer within 10 s");
}

#[test]
fn a_long_spiral_far_from_the_origin_gives_an_answer_within_10_s() {
    let text = SPIRAL
        .replace("length=\"30\"", "length=\"1e7\"")
        .replace("radiusEnd=\"200\"", "radiusEnd=\"1e7\"")
        .replace("<Start>50 150</Start>", "<Start>1e15 1e15</Start>")
        .replace("<PI>60 150</PI>", "<PI>1e15 1.00000000000001e15</PI>");
    let n = draw_within_10_s(text).expect("no answer within 10 s");
    assert!(n <= 20_000, "{n} vertices");
}

#[test]
fn a_transition_curve_lies_on_the_same_line_after_an_export_and_a_new_import() {
    for (len, first, last) in [(60.0, 80.0, -40.0), (60.0, -80.0, 40.0), (60.0, 40.0, -80.0), (80.0, 100.0, -100.0), (50.0, 80.0, 40.0), (90.0, 20.0, 15.0)] {
        let curve = Seg::Spiral { a: [155000.0, 463000.0], dir: 2.4, len, k0: 1.0 / first, k1: 1.0 / last };
        let axis = Axis { name: "as".into(), start: 100.0, segs: vec![curve.clone()], ground: None, design: None };
        let text = landxml::write(&Model { axes: vec![axis], ..Default::default() }, &landxml::Stamp::now()).unwrap();
        let read = landxml::parse(&text).unwrap();
        assert!(read.warnings.is_empty(), "{first} to {last}: {:?}", read.warnings);
        let line = Alignment { name: "as".into(), start: read.alignments[0].start, segs: read.alignments[0].segs.clone() };
        assert!((line.length() - len).abs() < 1e-4, "{first} to {last}: {} m", line.length());
        for i in 0..=20 {
            let along = len * f64::from(i) / 20.0;
            let (was, is) = (curve.at(along).0, line.at(along).0);
            assert!((was[0] - is[0]).hypot(was[1] - is[1]) < 1e-3, "{first} to {last} at {along}: {was:?} {is:?}");
        }
    }
}
