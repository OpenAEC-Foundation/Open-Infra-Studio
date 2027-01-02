use std::path::PathBuf;

use serde_json::Value;

use open_infra::gis::crs::{self, Transformer};
use open_infra::gis::site::Site;
use open_infra::gis::{bgt, servers, terrain};
use open_infra::{nlcs, tekenblad};

#[derive(Clone, Debug)]
struct Locatie {
    id: String,
    naam: String,
    lon: f64,
    lat: f64,
    land: String,
    crs: String,
    breedte: f64,
    hoogte: f64,
}

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

fn json(name: &str) -> Value {
    let p = data_dir().join(name);
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

fn locaties() -> Vec<Locatie> {
    let d = json("locaties.json");
    d["locaties"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            Locatie {
                id: l["id"].as_str().unwrap().into(),
                naam: l["naam"].as_str().unwrap().into(),
                lon: l["lon"].as_f64().unwrap(),
                lat: l["lat"].as_f64().unwrap(),
                land: l["land"].as_str().unwrap().into(),
                crs: l["crs"].as_str().unwrap().into(),
                breedte: l["breedte"].as_f64().unwrap(),
                hoogte: l["hoogte"].as_f64().unwrap(),
            }
        })
        .collect()
}

fn site(l: &Locatie) -> Site {
    let mut s = Site { label: l.naam.clone(), lon: l.lon, lat: l.lat, crs: l.crs.clone(), width: l.breedte, height: l.hoogte, ..Site::default() };
    s.reproject_origin().unwrap();
    s
}

#[test]
fn census_map_uses_the_scale_of_the_selected_boundaries() {
    let server = servers::find("w-us-census-tigerweb-boundaries-3857").unwrap();
    let xml = r#"<WMS_Capabilities version="1.3.0"><Capability>
        <Layer><CRS>EPSG:3857</CRS><MaxScaleDenominator>2000</MaxScaleDenominator>
          <Layer><Name>0</Name><MaxScaleDenominator>1000</MaxScaleDenominator></Layer>
          <Layer><Name>11</Name><MaxScaleDenominator>6000</MaxScaleDenominator></Layer>
          <Layer><Name>49</Name></Layer><Layer><Name>55</Name></Layer><Layer><Name>67</Name></Layer>
        </Layer>
    </Capability></WMS_Capabilities>"#;
    let caps = open_infra::gis::caps::parse_wms("https://example.invalid/wms", xml).unwrap();
    let mut site = Site { lon: -77.03653, lat: 38.8977, crs: "EPSG:3857".into(), width: 20_000.0, height: 20_000.0, ..Site::default() };
    site.reproject_origin().unwrap();
    let refusal = |choice| open_infra::import::service_layer(&site, &server, Some(&caps), None, choice, None, 0, &|_| {}).unwrap_err();
    for (choice, expected) in [(None, "1:6000"), (Some("67"), "1:2000"), (Some("67,lost_layer"), "lost_layer")] {
        let message = refusal(choice);
        assert!(message.contains(expected), "{choice:?}: {message}");
    }
}

#[test]
fn stelsel_per_locatie() {
    let mut fout = Vec::new();
    for l in locaties() {
        let op_land = crs::suggest_for(&l.land, l.lon, l.lat);
        let op_positie = crs::suggest(l.lon, l.lat);
        if op_land != l.crs {
            fout.push(format!("{}: op land '{}' → {op_land}, verwacht {}", l.id, l.land, l.crs));
        }
        if op_positie != l.crs {
            fout.push(format!("{}: op positie → {op_positie}, verwacht {}", l.id, l.crs));
        }
        if crs::known(&l.crs).is_none() {
            fout.push(format!("{}: {} is niet ingebouwd (zou zonder internet moeten werken)", l.id, l.crs));
        }
    }
    assert!(fout.is_empty(), "\n{}", fout.join("\n"));
}

#[test]
fn stelselkeuze_rond_de_grens() {
    let d = json("locaties.json");
    let g = &d["grenspunten"];
    let mut fout = Vec::new();
    let mut check = |naam: &str, lon: f64, lat: f64, verwacht: &str| {
        let s = crs::suggest(lon, lat);
        if s != verwacht {
            fout.push(format!("{naam} ({lon}, {lat}) → {s}, verwacht {verwacht}"));
        }
    };
    for p in g["nl"].as_array().unwrap() {
        check(p[0].as_str().unwrap(), p[1].as_f64().unwrap(), p[2].as_f64().unwrap(), "EPSG:28992");
    }
    for p in g["be"].as_array().unwrap() {
        check(p[0].as_str().unwrap(), p[1].as_f64().unwrap(), p[2].as_f64().unwrap(), "EPSG:31370");
    }
    for p in g["anders"].as_array().unwrap() {
        check(p[0].as_str().unwrap(), p[1].as_f64().unwrap(), p[2].as_f64().unwrap(), p[3].as_str().unwrap());
    }
    assert!(fout.is_empty(), "\n{}", fout.join("\n"));
}

#[test]
fn transformatie_heen_en_terug() {
    for l in locaties() {
        let t = Transformer::new("EPSG:4326", &l.crs).unwrap_or_else(|e| panic!("{}: {e}", l.id));
        let back = Transformer::new(&l.crs, "EPSG:4326").unwrap();
        let p = t.apply([l.lon, l.lat]).unwrap();
        let q = back.apply(p).unwrap();
        assert!((q[0] - l.lon).abs() < 1e-7 && (q[1] - l.lat).abs() < 1e-7, "{}: {:?} → {:?} → {:?}", l.id, [l.lon, l.lat], p, q);
        let e = t.apply([l.lon + 0.01, l.lat]).unwrap();
        let n = t.apply([l.lon, l.lat + 0.01]).unwrap();
        let dx = (e[0] - p[0]).hypot(e[1] - p[1]);
        let dy = (n[0] - p[0]).hypot(n[1] - p[1]);
        let expect_dx = 0.01_f64.to_radians() * 6_378_137.0 * l.lat.to_radians().cos();
        let expect_dy = 0.01_f64.to_radians() * 6_370_000.0;
        assert!((dx / expect_dx - 1.0).abs() < 0.01, "{}: oost-west-schaal {dx:.1} m, verwacht ~{expect_dx:.1}", l.id);
        assert!((dy / expect_dy - 1.0).abs() < 0.01, "{}: noord-zuid-schaal {dy:.1} m, verwacht ~{expect_dy:.1}", l.id);
    }
}

#[test]
fn projectlocatie_in_de_tekening() {
    for l in locaties() {
        for (absoluut, f) in [(true, 1.0), (true, 1000.0), (false, 1.0), (false, 1000.0)] {
            let mut s = site(&l);
            s.absolute = absoluut;
            let r = s.drawing_rect(f);
            assert!(((r[2] - r[0]) - l.breedte * f).abs() < 1e-6, "{}: breedte in de tekening", l.id);
            assert!(((r[3] - r[1]) - l.hoogte * f).abs() < 1e-6, "{}: hoogte in de tekening", l.id);
            let o = s.to_drawing([s.origin_e, s.origin_n], f);
            if absoluut {
                assert!((o[0] - s.origin_e * f).abs() < 1e-6, "{}: absoluut basispunt", l.id);
            } else {
                assert!(o[0].abs() < 1e-9 && o[1].abs() < 1e-9, "{}: relatief basispunt niet op 0,0", l.id);
            }
            let p = [s.origin_e + 12.345, s.origin_n - 67.89];
            let back = s.from_drawing(s.to_drawing(p, f), f);
            assert!((back[0] - p[0]).abs() < 1e-6 && (back[1] - p[1]).abs() < 1e-6, "{}: heen en terug", l.id);
        }
        let b = site(&l).bbox_lonlat().unwrap();
        assert!(b[0] < l.lon && l.lon < b[2] && b[1] < l.lat && l.lat < b[3], "{}: {b:?}", l.id);
    }
}

#[test]
fn bgt_kenmerken_naar_nlcs() {
    let d = json("bgt-kenmerken.json");
    let objecten = d["objecten"].as_array().unwrap();
    assert!(objecten.len() > 50);
    let mut fout = Vec::new();
    let mut lagen = std::collections::BTreeSet::new();
    for o in objecten {
        let c = o["collectie"].as_str().unwrap();
        let props = o["kenmerken"].as_object().unwrap();
        if bgt::is_label(c) {
            let obj = nlcs::bgt_label_object(c).unwrap_or_else(|| panic!("{c}: geen NLCS-object voor teksten"));
            lagen.insert(nlcs::layer(obj, nlcs::Status::B, "XX", nlcs::Element::T).name);
            continue;
        }
        let id = nlcs::bgt_lookup(c, props).map(|x| x.0).or_else(|| nlcs::bgt_default(c));
        match id.and_then(nlcs::object) {
            Some(obj) => {
                let l = nlcs::layer(obj, nlcs::Status::B, "XX", nlcs::Element::G);
                let delen: Vec<&str> = l.name.splitn(5, '-').collect();
                if delen.len() != 5 || delen[0] != "B" || delen[1] != "XX" || !l.name.ends_with("-G") || l.lineweight.is_none() {
                    fout.push(format!("{c}: ongeldige laag {}", l.name));
                }
                lagen.insert(l.name);
            }
            None => fout.push(format!("{c} {props:?}: geen NLCS-object")),
        }
    }
    println!("{} BGT-kenmerkcombinaties → {} NLCS-lagen", objecten.len(), lagen.len());
    assert!(fout.is_empty(), "\n{}", fout.join("\n"));
    assert!(lagen.len() >= 15, "te weinig onderscheid: {lagen:?}");
}

#[test]
fn hoogtelijnen_en_profiel_op_een_dijk() {
    let (w, h, cel) = (120usize, 80usize, 0.5);
    let mut g = terrain::Grid { x0: 100_000.0, y1: 400_040.0, cell: cel, w, h, z: vec![-2.0; w * h], beside: None };
    for r in 0..h {
        let y = g.y1 - (r as f64 + 0.5) * cel;
        let afstand = (y - 400_020.0).abs();
        let z = if afstand < 3.0 { 3.0 } else if afstand < 13.0 { 3.0 - (afstand - 3.0) / 2.0 } else { -2.0 };
        for c in 0..w {
            g.z[r * w + c] = z as f32;
        }
    }
    for r in 30..34 {
        for c in 50..54 {
            g.z[r * w + c] = f32::NAN;
        }
    }
    let (lo, hi) = g.range().unwrap();
    assert_eq!((lo, hi), (-2.0, 3.0));
    let niveaus = terrain::levels((lo, hi), 1.0).unwrap();
    assert_eq!(niveaus, vec![-2.0, -1.0, 0.0, 1.0, 2.0, 3.0]);
    let lijnen = terrain::contours(&g, &niveaus, 5.0);
    for (niveau, verwacht_y) in [(-1.0, [400_009.0, 400_031.0]), (0.0, [400_011.0, 400_029.0]), (1.0, [400_013.0, 400_027.0])] {
        let (_, l) = lijnen.iter().find(|(n, _)| *n == niveau).unwrap_or_else(|| panic!("geen hoogtelijn {niveau}"));
        for (pts, _) in l {
            for p in pts {
                let dichtst = verwacht_y.iter().map(|y| (p[1] - y).abs()).fold(f64::MAX, f64::min);
                assert!(dichtst < 0.6, "hoogtelijn {niveau} op y={} (verwacht {verwacht_y:?})", p[1]);
            }
        }
    }
    let route = [[100_030.0, 400_000.0], [100_030.0, 400_040.0]];
    let st = terrain::stations(&route, 1.0);
    assert_eq!(st.len(), 41);
    let kruin = st.iter().map(|(_, p)| g.sample(p[0], p[1]).unwrap_or(f64::MIN)).fold(f64::MIN, f64::max);
    assert!((kruin - 3.0).abs() < 1e-6, "kruin {kruin}");
}

#[test]
fn tekenblad_kiest_het_formaat() {
    let l = &locaties()[0];
    for (breedte, hoogte, schaal, formaat) in [(80.0, 60.0, 500.0, "A3"), (150.0, 120.0, 500.0, "A2"), (300.0, 250.0, 500.0, "A1"), (450.0, 350.0, 500.0, "A0"), (300.0, 250.0, 1000.0, "A2")] {
        let mut s = site(l);
        s.width = breedte;
        s.height = hoogte;
        assert_eq!(tekenblad::Page::at_scale(&s, schaal).paper(), formaat, "{breedte} × {hoogte} m op 1:{schaal}");
    }
}

#[test]
fn nap_notatie() {
    use open_infra::hoogte::nap;
    assert_eq!(nap(2.434, 2), open_infra::lang::tr("+2,43", "+2.43"));
    assert_eq!(nap(-6.1, 2), open_infra::lang::tr("-6,10", "-6.10"));
    assert_eq!(nap(322.5, 1), open_infra::lang::tr("+322,5", "+322.5"));
}

#[test]
fn a_place_decides_country_and_system_until_somebody_chooses_one() {
    use open_infra::gis::site::Place;
    use open_infra::localisation::Region::{self, International, Netherlands, UnitedStates};

    let place = |site: &mut Site, lon, lat, still_open| site.place(Place::Degrees { lon, lat, country: "" }, still_open).unwrap();
    for (name, lon, lat, region, crs) in [
        ("Berlin", 13.40, 52.52, International, "EPSG:25833"),
        ("Dordrecht", 4.669, 51.815, Netherlands, "EPSG:28992"),
        ("Washington", -77.0365, 38.8977, UnitedStates, "EPSG:32618"),
        ("Detroit", -83.0458, 42.3314, UnitedStates, "EPSG:32617"),
        ("Windsor", -83.037, 42.304, International, "EPSG:32617"),
        ("San Diego", -117.1611, 32.7157, UnitedStates, "EPSG:32611"),
        ("Tijuana", -117.02, 32.51, International, "EPSG:32611"),
        ("Vancouver", -123.12, 49.28, International, "EPSG:32610"),
        ("Toronto", -79.38, 43.65, International, "EPSG:32617"),
        ("Montreal", -73.57, 45.50, International, "EPSG:32618"),
        ("Anchorage", -149.90, 61.22, UnitedStates, "EPSG:32606"),
        ("Honolulu", -157.86, 21.31, UnitedStates, "EPSG:32604"),
        ("San Juan", -66.10, 18.45, UnitedStates, "EPSG:32619"),
    ] {
        for own_country in [Region::Netherlands, Region::UnitedStates] {
            let mut site = Site::for_region(own_country);
            place(&mut site, lon, lat, true);
            assert_eq!((site.region, site.crs.as_str()), (region, crs), "{name}");
        }
    }

    let mut drawn_in = Site::default();
    place(&mut drawn_in, 13.40, 52.52, false);
    assert_eq!(drawn_in.crs, "EPSG:28992", "a drawing with something in it keeps its system");

    let mut chosen = Site::default();
    chosen.choose_crs("EPSG:3857").unwrap();
    place(&mut chosen, 13.40, 52.52, true);
    assert_eq!(chosen.crs, "EPSG:3857", "a system somebody chose stays");
}
