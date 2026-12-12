//! Every integration test of the engine in one test program: one link and one
//! file on disk instead of one per test file. Each `mod` below is one subject.
//! Run one subject with `cargo test --test it <subject>::`.
//!
//! A test that changes process-wide state (an environment variable, the host
//! the bridge is attached to) stays its own file in `tests/`, as
//! `gis_library_workers.rs` does: here the tests share one process.

#[path = "../support/dwg.rs"]
mod dwg;
#[path = "../support/ifc_drawing.rs"]
mod ifc_drawing;
#[path = "../support/import_drawing.rs"]
mod import_drawing;

mod doorsnede_grote_tekening;
mod file_import_messages;
mod geodata_export;
mod geojson_roundtrip;
mod gis_export_roundtrip;
mod gml_safety;
mod ifc_dwg;
mod ifc_earthworks;
mod ifc_examples;
mod infra;
mod landxml_import;
mod landxml_spiral;
mod locaties;
mod nlcspp;
mod planning_render;
mod planning;
mod pr57_regressions;
mod profile_update;
mod xml_depth;
