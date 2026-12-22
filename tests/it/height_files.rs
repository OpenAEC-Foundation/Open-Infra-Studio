use std::io::{Read, Write};
use std::net::TcpListener;

use open_infra::sources::form::Form;
use open_infra::sources::heights::Ground;
use open_infra::things::kinds::Kinds;

fn serve() -> String {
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
            let file = std::fs::read(format!("{}/tests/fixtures/geotiff{path}", env!("CARGO_MANIFEST_DIR"))).unwrap();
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
        let mut read = |ground: &mut Ground| ground.grid(area, 0.5, &|| false, &|_| {}).unwrap().z;
        let (from_strips, from_tiles) = (read(&mut strips), read(&mut tiles));
        assert_eq!(from_strips.iter().filter(|z| z.is_nan()).count(), empty, "{area:?}");
        assert!(from_strips.iter().zip(&from_tiles).all(|(a, b)| a == b || (a.is_nan() && b.is_nan())), "{area:?}");
    }
    let corner = strips.grid([104_885.0, 425_374.5, 104_885.5, 425_375.0], 0.5, &|| false, &|_| {}).unwrap();
    assert_eq!(corner.z, [3.0]);
}
