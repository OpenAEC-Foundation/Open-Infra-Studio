use std::path::Path;

use open_infra::gis::files;

const PARCEL: f64 = 123456789.25;
const CADASTRE: i64 = 123456789012345678;
const TWO_POINTS: [[f64; 2]; 2] = [[2600010.0, 1200010.0], [2600030.0, 1200030.0]];

fn write_streets(shp: &Path, language: u8, width: u8, names: [&[u8]; 2]) {
    let header = |words: usize| {
        let mut h = [9994i32, 0, 0, 0, 0, 0, words as i32].iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>();
        h.extend([1000i32, 1].iter().flat_map(|n| n.to_le_bytes()));
        h.extend(TWO_POINTS.concat().iter().chain(&[0.0; 4]).flat_map(|n| n.to_le_bytes()));
        h
    };
    let (mut shapes, mut index) = (header(78), header(58));
    for (i, point) in TWO_POINTS.iter().enumerate() {
        shapes.extend([i as i32 + 1, 10].iter().flat_map(|n| n.to_be_bytes()));
        shapes.extend(1i32.to_le_bytes());
        shapes.extend(point.iter().flat_map(|n| n.to_le_bytes()));
        index.extend([50 + 14 * i as i32, 10].iter().flat_map(|n| n.to_be_bytes()));
    }
    let mut table = vec![3, 126, 12, 22, 2, 0, 0, 0, 129, 0, width + 31, 0];
    table.resize(29, 0);
    table.extend([language, 0, 0]);
    table.extend(b"STREET\0\0\0\0\0C\0\0\0\0");
    table.extend([width, 0]);
    table.resize(64, 0);
    table.extend(b"PARCEL\0\0\0\0\0F\0\0\0\0\x0c\x02");
    table.resize(96, 0);
    table.extend(b"CADASTRE\0\0\0N\0\0\0\0\x12\0");
    table.resize(128, 0);
    table.push(b'\r');
    for name in names {
        table.push(b' ');
        table.extend(name.iter().copied().chain(std::iter::repeat(b' ')).take(width.into()));
        table.extend(format!("{PARCEL:>12}{CADASTRE:>18}").bytes());
    }
    std::fs::write(shp, shapes).unwrap();
    std::fs::write(shp.with_extension("shx"), index).unwrap();
    std::fs::write(shp.with_extension("dbf"), table).unwrap();
}

#[test]
fn a_shapefile_gives_its_street_names_in_whatever_code_page_it_was_written() {
    const LATIN: [&[u8]; 2] = [b"K\xf6nigstra\xdfe", b"Rue de l\x92\xc9v\xeach\xe9"];
    const LATIN_READ: [&str; 2] = ["Königstraße", "Rue de l’Évêché"];
    let unicode = ["Święta".as_bytes(), "Тверская".as_bytes()];
    let cases: [(&str, u8, Option<&str>, u8, [&[u8]; 2], [&str; 2], bool); 12] = [
        ("byte 1252", 0x03, None, 30, LATIN, LATIN_READ, false),
        ("nothing named", 0, None, 30, LATIN, LATIN_READ, true),
        ("unknown name beside", 0x03, Some("KLINGON"), 30, LATIN, LATIN_READ, true),
        ("wrong name beside", 0x03, Some("UTF-8"), 30, LATIN, LATIN_READ, true),
        ("1250", 0, Some("ANSI 1250"), 30, [b"\x8cwi\xeata", b"\xaf\xf3\xb3ta"], ["Święta", "Żółta"], false),
        ("name beside goes before byte", 0x03, Some("1251"), 30, [b"\xd2\xe2\xe5\xf0\xf1\xea\xe0\xff", b"\xcc\xe8\xf0"], ["Тверская", "Мир"], false),
        ("1253", 0xCB, None, 30, [b"\xcf\xe4\xfc\xf2", b"\xc5\xf1\xec\xef\xfd"], ["Οδός", "Ερμού"], false),
        ("932 cut in a character", 0x13, None, 5, [b"\x8f\x61\x92\x4a\x8b\xe6", b"\x8b\xe2\x8d\xc0"], ["渋谷", "銀座"], false),
        ("dos 850", 0x02, None, 30, [b"K\x94nig", b"Stra\xe1e"], ["König", "Straße"], false),
        ("utf-8 not named", 0x57, None, 30, unicode, ["Święta", "Тверская"], false),
        ("utf-8 under byte 1252", 0x03, None, 30, unicode, ["Święta", "Тверская"], true),
        ("utf-8 cut in a character", 0, Some("UTF-8"), 7, unicode, ["Święt", "Тве"], false),
    ];
    let dir = std::env::temp_dir().join(format!("oi-code-pages-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (case, language, beside, width, written, expected, assumed) in cases {
        let shp = dir.join("streets.shp");
        write_streets(&shp, language, width, written);
        let _ = std::fs::remove_file(shp.with_extension("cpg"));
        if let Some(name) = beside {
            std::fs::write(shp.with_extension("cpg"), name).unwrap();
        }
        let read = files::read(&shp, None).unwrap();
        let names: Vec<_> = read.features.iter().map(|f| f.props["STREET"].as_str().unwrap()).collect();
        assert_eq!(names, expected, "{case}");
        assert!(read.features.iter().all(|f| f.props["PARCEL"] == PARCEL && f.props["CADASTRE"] == CADASTRE), "{case}: {:?}", read.features[0].props);
        assert_eq!(!read.warnings.is_empty(), assumed, "{case}: {:?}", read.warnings);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
