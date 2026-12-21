use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ocs_plugin_api::host::codec::{CadDocument, DwgReader};

use open_infra::gis::site::unit_factor_for_insunits;
use open_infra::ifc;

use crate::ifc_drawing::site_of;
use crate::things_dwg::{draw, save_and_read, VERSIONS};

#[test]
#[ignore = "reads a DWG from disk; run with --ignored"]
fn export_a_real_drawing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dwg: PathBuf = std::env::var_os("OI_IFC_DWG").map(PathBuf::from).unwrap_or_else(|| root.join("examples/dordrecht-nlcs/dordrecht-grote-kerk-nlcs.dwg"));
    let dir = root.join("target/ifc-test");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join(format!("{}.ifc", dwg.file_stem().unwrap().to_string_lossy()));
    let r = export(&dwg, |src| ifc::write(src, &ifc::Options::default(), &out).expect("export"));
    println!("{}, {:.1} MB", r.summary(), std::fs::metadata(&out).unwrap().len() as f64 / 1e6);
    assert!(r.objects() > 0);
}

#[test]
fn unrelated_drawings_are_other_projects() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ids = |name: &str| {
        let ifc = export(&root.join("examples/infra-bibliotheek").join(name), |src| {
            String::from_utf8(ifc::export(src, &ifc::Options::default(), Vec::new(), &mut ifc::Report::default()).expect("export")).unwrap()
        });
        ["IFCPROJECT", "IFCSITE"].map(|class| {
            let line = ifc.lines().find(|l| l.contains(&format!("={class}("))).unwrap();
            line.split('\'').nth(1).unwrap().to_string()
        })
    };
    let (a, b) = (ids("aansluitvoorbeeld.dwg"), ids("catalogus.dwg"));
    assert!(a.iter().all(|g| !b.contains(g)), "{a:?} {b:?}");
}

#[test]
fn things_keep_their_globalid_in_every_dwg_version() {
    let ids = |doc: &CadDocument| -> BTreeMap<String, String> {
        let src = ifc::Source { doc, f: 1.0, site: None, name: "things.dwg".into(), drawing: open_infra::identity::drawing_of(doc) };
        let out = ifc::export(&src, &ifc::Options { things: true, ..ifc::Options::default() }, Vec::new(), &mut ifc::Report::default()).expect("export");
        let ifc = String::from_utf8(out).unwrap();
        ["IFCBUILDING(", "IFCGEOGRAPHICELEMENT(", "IFCPIPESEGMENT("]
            .iter()
            .flat_map(|class| ifc.lines().filter(move |l| l.contains(&format!("={class}"))))
            .map(|l| {
                let fields: Vec<&str> = l.split('\'').collect();
                (fields[3].rsplit(' ').next().unwrap().to_string(), fields[1].to_string())
            })
            .collect()
    };
    let mut doc = CadDocument::new();
    let drawn = draw(&mut doc);
    let from_thing: BTreeMap<String, String> = drawn.things.iter().map(|t| (t.record.origin.as_ref().unwrap().source.clone().unwrap(), ifc::step::compress(t.id.as_bytes()))).collect();
    assert_eq!(ids(&doc), from_thing);
    for version in VERSIONS {
        let back = save_and_read(&doc, *version, "ifc-things");
        assert_eq!(ids(&back), from_thing, "{version:?}");
    }
}

fn export<R>(dwg: &Path, write: impl FnOnce(&ifc::Source) -> R) -> R {
    let t = Instant::now();
    let doc = DwgReader::from_file(dwg).expect("open").read().expect("read");
    let site = site_of(&doc);
    let f = unit_factor_for_insunits(doc.header.insertion_units as i64);
    println!("{}: {} entities, read in {:.1} s, {} drawing units per metre, site {:?}", dwg.display(), doc.model_space_entities().count(), t.elapsed().as_secs_f64(), f, site.as_ref().map(|s| (&s.label, &s.crs)));
    let name = dwg.file_name().unwrap().to_string_lossy().into_owned();
    write(&ifc::Source { doc: &doc, f, site: site.as_ref(), name, drawing: open_infra::identity::drawing_of(&doc) })
}
