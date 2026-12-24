use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ocs_plugin_api::host::codec::{xdata::XDataValue, EntityType};
use open_infra::{basisdata::{self, KlicOptions}, bridge, gis::{klic, site::Site}, lang::tr};

use crate::import_drawing::Drawing;

type Vertex = (i64, i64);

fn object_data(entity: &EntityType) -> BTreeMap<String, String> {
    let record = entity.common().extended_data.get_record("OPENINFRA");
    let texts = record.into_iter().flat_map(|r| &r.values).filter_map(|v| if let XDataValue::String(text) = v { text.split_once('=') } else { None });
    texts.map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

fn delivery() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/klic/GI_gebiedsinformatielevering_99G0000001_1_V2.xml")
}

fn imported(path: &Path) -> (String, Vec<(BTreeMap<String, String>, String, Vec<Vertex>)>) {
    let site = Site { crs: "EPSG:28992".into(), ..Site::default() };
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 74201, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let answer = bridge::with_command_context(target, Some(site.clone()), None, || basisdata::klic_place(&site, &klic::read(path).unwrap(), &KlicOptions::default())).unwrap();
    let entities = drawing.entities.lock().unwrap();
    let lines = entities.iter().filter_map(|entity| match entity {
        EntityType::LwPolyline(line) => Some((object_data(entity), line.common.layer.clone(), line.vertices.iter().map(|v| (v.location.x.round() as i64, v.location.y.round() as i64)).collect())),
        _ => None,
    });
    (answer, lines.collect())
}

#[test]
fn a_klic_delivery_is_drawn_or_named_down_to_a_kind_nobody_thought_of() {
    let (answer, lines) = imported(&delivery());
    let drawn = |id: &str| lines.iter().filter(|(data, _, _)| data.get("gmlId").is_some_and(|gml| gml.ends_with(id))).collect::<Vec<_>>();

    let water = drawn(".waterleiding");
    assert_eq!(water.iter().map(|(_, _, line)| line.clone()).collect::<Vec<_>>(), [vec![(203005, 503010), (203040, 503010)], vec![(203050, 503010), (203095, 503010)]]);
    assert!(water.iter().all(|(data, _, _)| data["status"].starts_with("buiten gebruik")));
    for (id, layer) in [(".weesleiding", "-KL-WEESLEIDING-"), (".kabelgoot", "-KL-DATA_MANTELBUIS-"), (".rioolleiding", "-RI-GWA_RIOOLLEIDING-"), ("._Graafpolygoon_99G0000001", "-ZZ-GRENS_WERK-")] {
        let found = drawn(id);
        assert_eq!(found.len(), 1, "{id}");
        assert!(found[0].1.contains(layer), "{id}: {}", found[0].1);
    }
    assert_eq!(drawn(".rioolleiding")[0].0["netbeheerder"], "SYNTHETIC Gemeente");
    assert!(lines.iter().flat_map(|(_, _, line)| line).all(|(x, y)| (203000..=203100).contains(x) && (503000..=503060).contains(y)), "{lines:?}");

    for named in [
        tr("5 van de 10 objecten getekend", "5 of the 10 objects drawn"),
        tr("2× Zoemkast (soort die dit programma niet kent)", "2× Zoemkast (a kind this program does not know)"),
        tr("NIET getekend, want het tracé staat niet in de levering: 1× kabel of leiding (nl.imkl-KL9999.kabel_zonder_trace)", "NOT drawn, because the route is not in the delivery: 1× cable or pipe (nl.imkl-KL9999.kabel_zonder_trace)"),
        tr("NIET getekend, want de plaats is niet in RD opgegeven: 1× kabel of leiding (nl.imkl-KL9999.waterleiding_in_graden)", "NOT drawn, because the place is not given in RD: 1× cable or pipe (nl.imkl-KL9999.waterleiding_in_graden)"),
        tr("Geen gegevens gekregen van: SYNTHETIC Zwijger.", "No data received from: SYNTHETIC Zwijger."),
        tr("1 buiten gebruik maar nog in de grond, 1 geprojecteerd en nog niet aangelegd", "1 out of use but still in the ground, 1 planned and not built yet"),
        tr("nog niet overgenomen: 1× op een punt", "not taken over yet: 1× at a point"),
    ] {
        assert!(answer.contains(named), "{named}\n{answer}");
    }
}

#[test]
fn a_delivery_as_the_zip_of_the_kadaster_gives_the_same_drawing() {
    let delivery = delivery();
    let folder = std::env::temp_dir().join(format!("oi-klic-zip-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("Levering_99G0000001_1.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    zip.start_file(delivery.file_name().unwrap().to_str().unwrap(), zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&std::fs::read(&delivery).unwrap()).unwrap();
    zip.finish().unwrap();

    let from_zip = imported(&path);
    std::fs::remove_dir_all(folder).unwrap();
    assert!(from_zip.0.contains("KLIC 99G0000001:"), "{}", from_zip.0);
    assert_eq!(from_zip, imported(&delivery));
}
