//! IFC 4.3 export of a real drawing, read straight from the DWG (no Open
//! CAD Studio needed): the project location from the drawing's OPENINFRA
//! dictionary, the units from its header.
//!
//!     cargo test --test it -- --ignored --nocapture ifc_dwg::
//!     OI_IFC_DWG=docs/video/bron/data/dordrecht-showcase.dwg cargo test --test it -- --ignored --nocapture ifc_dwg::
//!
//! `export_a_real_drawing` writes target/ifc-test/<drawing>.ifc; check it with
//! `python tests/ifc_validate.py target/ifc-test/<drawing>.ifc`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use ocs_plugin_api::host::codec::DwgReader;

use open_infra::gis::site::unit_factor_for_insunits;
use open_infra::ifc;

use crate::ifc_drawing::site_of;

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

/// Two unrelated drawings from before drawings had an identity, exported
/// straight from their files: two projects, not one.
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

/// Export `dwg` as GIS_IFC would, read straight from the file, with `write`.
fn export<R>(dwg: &Path, write: impl FnOnce(&ifc::Source) -> R) -> R {
    let t = Instant::now();
    let doc = DwgReader::from_file(dwg).expect("open").read().expect("read");
    let site = site_of(&doc);
    let f = unit_factor_for_insunits(doc.header.insertion_units as i64);
    println!("{}: {} entities, read in {:.1} s, {} drawing units per metre, site {:?}", dwg.display(), doc.model_space_entities().count(), t.elapsed().as_secs_f64(), f, site.as_ref().map(|s| (&s.label, &s.crs)));
    let name = dwg.file_name().unwrap().to_string_lossy().into_owned();
    write(&ifc::Source { doc: &doc, f, site: site.as_ref(), name, drawing: open_infra::identity::drawing_of(&doc) })
}
