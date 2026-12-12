//! Write real drawing objects through the pinned host codec before using them again.
use ocs_plugin_api::host::codec::{
    tables::{AppId, Layer},
    CadDocument, DwgReader, DwgWriter,
};

pub fn reopen(mut doc: CadDocument) -> CadDocument {
    let mut app = AppId::new(open_infra::bridge::XDATA_APP);
    app.handle = doc.allocate_handle();
    doc.app_ids.add(app).unwrap();
    let layers: std::collections::BTreeSet<_> = doc.model_space_entities().map(|e| e.common().layer.clone()).collect();
    for name in layers {
        if doc.layers.get(&name).is_none() {
            let mut layer = Layer::new(&name);
            layer.handle = doc.allocate_handle();
            doc.layers.add(layer).unwrap();
        }
    }
    let path = std::env::temp_dir().join(format!("open-infra-{}-{}.dwg", module_path!().replace("::", "-"), std::process::id()));
    DwgWriter::write_to_file(&path, &doc).unwrap();
    let result = DwgReader::from_file(&path).unwrap().read();
    std::fs::remove_file(path).unwrap();
    result.unwrap().into()
}
