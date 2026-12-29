use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use serde_json::{json, Value as Json};

use open_infra::gis::crs::Transformer;
use open_infra::sources::fetch::{self, Area, Request};
use open_infra::gis::reach::Nearness;
use open_infra::sources::form::Form;
use open_infra::sources::reader::ReadFrom;
use open_infra::sources::heights::Ground;
use open_infra::things::kinds::Kinds;

fn serve(answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let own = host.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines: Vec<String> = BufReader::new(&stream).lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let target = lines.first().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("/");
            let (status, body) = answer(&own, target);
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    host
}

fn form(change: Json) -> Form {
    let mut form = json!({
        "form": 1, "id": "invented", "revision": 1, "name": {"en": "Invented"}, "attribution": "Invented test data",
        "layers": [{"name": "file"}]
    });
    form.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    Form { read_from: ReadFrom::typed(Nearness::ThisComputer), ..Form::parse(&form.to_string(), &Kinds::shipped().unwrap()).unwrap() }
}

fn evidence(says: &str) -> Json {
    json!({"at": "layer", "says": says})
}

fn rectangle([w, s, e, n]: [f64; 4]) -> Json {
    json!({"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]})
}

const LAKES: &str = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="w" xmlns:ows="o"><ows:OperationsMetadata><ows:Operation name="GetFeature"><ows:Parameter name="outputFormat"><ows:Value>application/json</ows:Value></ows:Parameter></ows:Operation></ows:OperationsMetadata>
<wfs:FeatureTypeList><wfs:FeatureType><wfs:Name>lakes</wfs:Name><wfs:DefaultCRS>urn:ogc:def:crs:EPSG::4326</wfs:DefaultCRS><ows:WGS84BoundingBox><ows:LowerCorner>1 1</ows:LowerCorner><ows:UpperCorner>70 70</ows:UpperCorner></ows:WGS84BoundingBox></wfs:FeatureType></wfs:FeatureTypeList></wfs:WFS_Capabilities>"#;

#[test]
fn a_wfs_keeps_its_objects_in_place_when_a_mirrored_place_also_lies_in_the_layer() {
    let around_everything = json!({"type": "LineString", "coordinates": [[2.0, 2.0], [60.0, 60.0]]});
    let here = json!({"type": "Point", "coordinates": [10.005, 50.005]});
    let mirrored = json!({"type": "Point", "coordinates": [50.105, 10.105]});
    let far = json!({"type": "Point", "coordinates": [1.5, 69.0]});
    let host = serve(move |_, target| {
        if target.contains("GetCapabilities") {
            return (200, LAKES.to_owned());
        }
        if !target.contains("REQUEST=GetFeature") {
            return (500, "broken".to_owned());
        }
        let asked = target.split(['?', '&']).find_map(|kv| kv.strip_prefix("BBOX="));
        let found = match asked.map(|b| b.split("%2C").take(4).map(|n| n.parse().unwrap()).collect::<Vec<f64>>()) {
            None => vec![&around_everything, &here, &far],
            Some(b) => {
                let meets = |x: f64, y: f64| b[0] <= y && y <= b[2] && b[1] <= x && x <= b[3];
                [(&here, 10.005, 50.005), (&mirrored, 50.105, 10.105)].into_iter().filter(|(_, x, y)| meets(*x, *y)).map(|(g, _, _)| g).collect()
            }
        };
        let features: Vec<Json> = found.into_iter().enumerate().map(|(i, g)| json!({"type": "Feature", "id": format!("lakes.{i}"), "properties": {}, "geometry": g})).collect();
        (200, json!({"type": "FeatureCollection", "numberReturned": features.len(), "features": features}).to_string())
    });
    let form = form(json!({
        "technique": "wfs", "url": format!("{host}/wfs"), "layers": [{"name": "lakes"}], "delivery": "objects", "subject": "water",
        "meaning": {"kind": "water_course", "identifier": ["id"], "status": {"all": "existing"},
            "evidence": {"kind": evidence("lakes"), "identifier": evidence("id"), "status": evidence("lakes")}}
    }));
    let places = |bbox: [f64; 4]| -> Vec<Json> {
        let area = Area { crs: "EPSG:4326".into(), bbox };
        let delivery = fetch::fetch(Request { form: &form, layer: "lakes", together: &Default::default(), area, key: None, most: None, large: true, cancelled: &|| false, progress: &|_| {} }).unwrap();
        delivery.features.iter().map(|f| f["geometry"]["coordinates"].clone()).collect()
    };
    assert_eq!(places([10.0, 50.0, 10.01, 50.01]), [json!([10.005, 50.005])]);
    assert!(places([10.1, 50.1, 10.11, 50.11]).is_empty());
}

#[test]
fn a_wfs_that_refuses_json_is_read_in_the_gml_it_offers() {
    let host = serve(|own, target| {
        if target.contains("GetCapabilities") {
            return (200, format!(r#"<w:WFS_Capabilities version="2.0.0" xmlns:w="w" xmlns:o="o" xmlns:x="http://www.w3.org/1999/xlink"><o:OperationsMetadata><o:Operation name="GetFeature"><o:DCP><o:HTTP><o:Get x:href="{own}/wfs"/></o:HTTP></o:DCP><o:Parameter name="outputFormat"><o:Value>text/xml; subtype=gml/3.2.1</o:Value></o:Parameter></o:Operation></o:OperationsMetadata>
                <w:FeatureTypeList><w:FeatureType><w:Name>house</w:Name><w:DefaultCRS>urn:ogc:def:crs:EPSG::3044</w:DefaultCRS></w:FeatureType></w:FeatureTypeList></w:WFS_Capabilities>"#));
        }
        if target.contains("OUTPUTFORMAT=") && !target.contains("gml") {
            return (400, "<ExceptionReport><ExceptionText>InvalidParameterValue</ExceptionText></ExceptionReport>".into());
        }
        let house = r#"<w:member><house g:id="h1"><use>school</use><shape><g:LineString><g:posList>5645345 356440 5645327 356442</g:posList></g:LineString></shape></house></w:member>"#;
        let unread = r#"<w:member><house g:id="h2"><shape><g:Solid/></shape></house></w:member>"#;
        let (next, member) = if target.contains("STARTINDEX=1") { ("", unread) } else { (r#"next="page""#, house) };
        (200, format!(r#"<w:FeatureCollection numberMatched="unknown" numberReturned="1" {next} xmlns:w="w" xmlns:g="http://www.opengis.net/gml/3.2">{member}</w:FeatureCollection>"#))
    });
    let site = open_infra::gis::site::Site { crs: "EPSG:25832".into(), origin_e: 356450.0, origin_n: 5645350.0, width: 200.0, height: 200.0, ..Default::default() };
    let caps = open_infra::gis::caps::fetch_wfs(&format!("{host}/wfs")).unwrap();
    let got = open_infra::gis::wfs::fetch(&site, &caps, &caps.types[0], 1000, &|_| {}).unwrap();
    let [house] = got.features.as_slice() else { panic!("{} houses", got.features.len()) };
    assert_eq!(house.lines[0].0, [[356440.0, 5645345.0], [356442.0, 5645327.0]]);
    assert_eq!(house.props["use"], "school");
    assert!(!got.truncated && got.gaps.len() == 1 && got.gaps[0].contains("Solid"), "{:?}", got.gaps);
}

fn slope(east: f64) -> f64 {
    (east - 700_000.0) / 100.0
}

#[test]
fn heights_come_from_the_sheets_an_index_names_also_across_two_systems() {
    const CELL: f64 = 5.0;
    const SIDE: usize = 60;
    let (west, south) = (699_800.0, 5_600_000.0);
    let to_33 = Transformer::new("EPSG:25832", "EPSG:25833").unwrap();
    let to_32 = Transformer::new("EPSG:25833", "EPSG:25832").unwrap();
    let to_lonlat = Transformer::new("EPSG:25832", "EPSG:4326").unwrap();
    let corner = to_33.apply([west + 290.0, south]).unwrap().map(|v| (v / CELL).floor() * CELL);
    let centre = |from: [f64; 2], i: usize| [from[0] + ((i % SIDE) as f64 + 0.5) * CELL, from[1] + ((SIDE - 1 - i / SIDE) as f64 + 0.5) * CELL];
    let left: String = (0..SIDE * SIDE).map(|i| centre([west, south], i)).map(|[x, y]| format!("{x} {y} {:.3}\n", slope(x))).collect();
    let right: String = (0..SIDE * SIDE).map(|i| format!("{:.3} ", slope(to_32.apply(centre(corner, i)).unwrap()[0]))).collect();
    let right = format!("ncols {SIDE}\nnrows {SIDE}\nxllcorner {}\nyllcorner {}\ncellsize {CELL}\nnodata_value -9999\n{right}", corner[0], corner[1]);
    let outline = |x: f64| {
        let ([w, s], [e, n]) = (to_lonlat.apply([x, south - 20.0]).unwrap(), to_lonlat.apply([x + 330.0, south + 320.0]).unwrap());
        rectangle([w, s, e, n])
    };
    let (left_outline, right_outline) = (outline(west - 20.0), outline(west + 280.0));
    let host = serve(move |host, target| match target {
        "/index.geojson" => (200, json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"file": format!("{host}/sheet one.xyz"), "zone": 32}, "geometry": left_outline},
            {"type": "Feature", "properties": {"file": "two.asc", "zone": 33}, "geometry": right_outline},
            {"type": "Feature", "properties": {"file": "missing.asc", "zone": 32}, "geometry": rectangle([0.0, 0.0, 1.0, 1.0])},
        ]}).to_string()),
        "/sheet%20one.xyz" => (200, left.clone()),
        "/two.asc" => (200, right.clone()),
        _ => (500, String::new()),
    });
    let form = form(json!({
        "technique": "cog", "url": format!("{host}/index.geojson"), "delivery": "heights", "subject": "height", "crs": "EPSG:25832", "cell": CELL,
        "find": [{"technique": "file", "link": "file", "link_crs": {"field": "zone", "map": {"32": "EPSG:25832", "33": "EPSG:25833"}}}],
        "meaning": {"model": "ground", "properties": {"height": {"unit": "m", "datum": "EPSG:7837", "band": 1}},
            "evidence": {"model": evidence("ground"), "properties.height": evidence("height"), "properties.height.unit": evidence("metres"), "properties.height.datum": evidence("DHHN2016")}}
    }));
    let mut ground = Ground::open(&form, None, None).unwrap();
    let grid = ground.grid([west + 20.0, south + 40.0, west + 520.0, south + 240.0], CELL, &|| false, &|_| {}).unwrap();
    for i in 0..grid.z.len() {
        let [x, _] = grid.centre(i % grid.w, i / grid.w);
        assert!((f64::from(grid.z[i]) - slope(x)).abs() < 0.02, "{x}: {} instead of {}", grid.z[i], slope(x));
    }
}

#[test]
fn an_atom_draft_keeps_every_file_when_entries_have_no_outlines() {
    use open_infra::gis::http::Caller;
    use open_infra::sources::{draft, recognise};

    let host = serve(|host, path| match path {
        "/trees.xml" => {
            let entries: String = ["north", "south", "west"].map(|area| format!(r#"<entry><title>{area}</title><link rel="alternate" type="application/geo+json" href="{host}/{area}.geojson"/></entry>"#)).concat();
            (200, format!(r#"<feed xmlns="http://www.w3.org/2005/Atom">{entries}</feed>"#))
        }
        _ => (200, json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": path}, "geometry": {"type": "Point", "coordinates": [10.005, 50.005]}}]}).to_string()),
    });
    let caller = Caller::no_nearer_than(Nearness::ThisComputer);
    let recognise::Found::Recognised(spot) = recognise::recognise(&caller, &format!("{host}/trees.xml")) else { panic!("no draft") };
    let draft = draft::start(&spot, Nearness::ThisComputer);
    let form = form(json!({
        "technique": draft.technique, "url": draft.url, "find": draft.find, "delivery": "objects", "subject": "vegetation",
        "meaning": {"kind": "tree", "identifier": ["id"], "status": {"all": "existing"},
            "evidence": {"kind": evidence("trees"), "identifier": evidence("id"), "status": evidence("existing trees")}}
    }));
    let area = Area { crs: "EPSG:4326".into(), bbox: [10.0, 50.0, 10.01, 50.01] };
    let trees = fetch::fetch(Request { form: &form, layer: "file", together: &Default::default(), area, key: None, most: None, large: true, cancelled: &|| false, progress: &|_| {} }).unwrap();
    let mut ids: Vec<_> = trees.features.iter().map(|tree| tree["properties"]["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["/north.geojson", "/south.geojson", "/west.geojson"]);
}

#[test]
fn the_latest_height_wins_only_when_the_dates_tell_which_is_later() {
    let height = |page: String| {
        let host = serve(move |_, path| match path {
            "/index" => (200, page.clone()),
            _ => {
                let height = if path == "/new.asc" { "2 " } else { "1 " };
                (200, format!("ncols 40\nnrows 40\nxllcorner 500000\nyllcorner 5600000\ncellsize 5\nnodata_value -9999\n{}", height.repeat(1600)))
            }
        });
        let form = form(json!({
            "technique": "cog", "url": format!("{host}/index"), "delivery": "heights", "subject": "height", "crs": "EPSG:25832", "cell": 5,
            "find": [{"as": "html", "link": "href", "newest": "after"}],
            "meaning": {"model": "ground", "properties": {"height": {"unit": "m", "datum": "EPSG:7837", "band": 1}},
                "evidence": {"model": evidence("ground"), "properties.height": evidence("height"), "properties.height.unit": evidence("metres"), "properties.height.datum": evidence("DHHN2016")}}
        }));
        Ground::open(&form, None, None).and_then(|mut ground| ground.grid([500050.0, 5600050.0, 500150.0, 5600150.0], 5.0, &|| false, &|_| {})).map(|grid| grid.z[5])
    };
    let heights = |old: &str, new: &str| height(format!("<pre><a href='old.asc'>old</a> {old} 10:11 200\n<a href='new.asc'>new</a> {new} 10:11 200</pre>"));
    let iis = "<pre>12/31/2022 10:11 AM 200 <a href='old.asc'>old</a><br>1/25/2024 10:11 AM 200 <a href='new.asc'>new</a><br>6/30/2020 10:11 AM 200 <a href='extra.asc'>extra</a></pre>";
    assert_eq!(height(iis.into()).unwrap(), 2.0);
    assert_eq!(heights("31-Dec-2022", "04-Jan-2024").unwrap(), 2.0);
    assert_eq!(heights("12/31/2022", "1/4/2024").unwrap(), 2.0);
    assert!(heights("1/4/2024", "4/1/2024").is_err());
}
