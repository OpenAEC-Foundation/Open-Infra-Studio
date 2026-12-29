use std::io::{Read, Write};
use std::net::TcpListener;

use open_infra::gis::reach::Nearness;
use open_infra::sources::form::Form;
use open_infra::sources::reader::ReadFrom;
use open_infra::sources::heights::Ground;
use open_infra::things::kinds::Kinds;

fn serve() -> String {
    serving(|path| std::fs::read(format!("{}/tests/fixtures/geotiff{path}", env!("CARGO_MANIFEST_DIR"))).unwrap())
}

fn serving(file_at: impl Fn(&str) -> Vec<u8> + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 8192];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf).unwrap() {
                    0 => break,
                    n => request.extend_from_slice(&buf[..n]),
                }
            }
            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let mut words = text.split_whitespace();
            let (method, path) = (words.next().unwrap(), words.next().unwrap());
            let file = file_at(path);
            let asked = text.split("bytes=").nth(1).and_then(|r| r.lines().next()?.split_once('-')).map(|(a, b)| (a.parse::<usize>().unwrap(), b.trim().parse::<usize>().unwrap()));
            let (status, body) = match asked {
                Some((from, to)) => (206, &file[from..(to + 1).min(file.len())]),
                None => (200, &file[..]),
            };
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: image/tiff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            if method == "get" {
                let _ = stream.write_all(body);
            }
        }
    });
    host
}

fn ground(host: &str, file: &str) -> Ground {
    let mut form = Form::parse(include_str!("../../assets/forms/copernicus-glo30.json"), &Kinds::shipped().unwrap()).unwrap();
    form.url = format!("http://{host}/{file}");
    form.read_from = ReadFrom::typed(Nearness::ThisComputer);
    form.tiles = None;
    form.crs = None;
    form.cell = None;
    Ground::open(&form, None, None).unwrap()
}

#[test]
fn heights_from_a_file_in_strips_equal_those_from_the_same_file_in_tiles() {
    let host = serve();
    let (mut strips, mut tiles) = (ground(&host, "strips.tif"), ground(&host, "tiles.tif"));
    assert_eq!((strips.crs.as_str(), strips.native), ("EPSG:28992", 0.5));
    for (area, empty) in [([104_885.0, 425_330.0, 104_945.0, 425_375.0], 390), ([104_900.0, 425_345.0, 104_912.0, 425_351.0], 0), ([104_930.0, 425_330.0, 104_945.0, 425_332.0], 0)] {
        let read = |ground: &mut Ground| ground.grid(area, 0.5, &|| false, &|_| {}).unwrap().z;
        let (from_strips, from_tiles) = (read(&mut strips), read(&mut tiles));
        assert_eq!(from_strips.iter().filter(|z| z.is_nan()).count(), empty, "{area:?}");
        assert!(from_strips.iter().zip(&from_tiles).all(|(a, b)| a == b || (a.is_nan() && b.is_nan())), "{area:?}");
    }
    let corner = strips.grid([104_885.0, 425_374.5, 104_885.5, 425_375.0], 0.5, &|| false, &|_| {}).unwrap();
    assert_eq!(corner.z, [3.0]);
}

#[test]
fn a_zip_with_terrain_and_surface_delivers_the_one_the_form_names_and_never_a_guess() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, height) in [("Site_7_DSM.asc", 31), ("Site_7_DTM.asc", 12)] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        write!(zip, "ncols 2\nnrows 2\nxllcorner 100000\nyllcorner 400000\ncellsize 1\nNODATA_value -9999\n{height} {height}\n{height} {height}\n").unwrap();
    }
    let zip = zip.finish().unwrap().into_inner();
    let host = serving(move |_| zip.clone());
    let read = |name: &str| {
        let mut form = Form::parse(include_str!("../../assets/forms/copernicus-glo30.json"), &Kinds::shipped().unwrap()).unwrap();
        form.url = format!("http://{host}/site_7.zip");
        form.read_from = ReadFrom::typed(Nearness::ThisComputer);
    form.tiles = None;
        form.crs = Some("EPSG:28992".into());
        form.cell = Some(1.0);
        form.layers[0].name = name.into();
        Ground::open(&form, None, None).and_then(|mut ground| ground.grid([100_000.0, 400_000.0, 100_002.0, 400_002.0], 1.0, &|| false, &|_| {})).map(|grid| grid.z).map_err(|e| e.to_string())
    };
    assert_eq!(read("*_dtm.asc").unwrap(), [12.0; 4]);
    assert_eq!(read("*_dsm.asc").unwrap(), [31.0; 4]);
    for unclear in ["*.asc", "file", "*_chm.asc"] {
        let said = read(unclear).unwrap_err();
        assert!(said.contains("Site_7_DSM.asc") && said.contains("Site_7_DTM.asc"), "{unclear}: {said}");
    }
}
