use std::path::PathBuf;

use ocs_plugin_api::host::codec::plot_style::PlotStyleTable;
use ocs_plugin_api::host::codec::types::aci_to_rgb;

pub const NAME: &str = "open-infra-nlcs.ctb";
const MOST_LUMINANCE_ON_WHITE: f64 = 0.3;
const TEXT_SIZES_MM: [f64; 5] = [1.8, 2.5, 3.5, 5.0, 7.0];

fn on_white(rgb: [u8; 3]) -> [u8; 3] {
    let linear = rgb.map(|c| (f64::from(c) / 255.0).powf(2.2));
    let luminance = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
    let keep = (MOST_LUMINANCE_ON_WHITE / luminance.max(1e-9)).min(1.0);
    linear.map(|c| ((c * keep).powf(1.0 / 2.2) * 255.0).round() as u8)
}

fn table() -> PlotStyleTable {
    let text: Vec<u8> = TEXT_SIZES_MM.iter().filter_map(|mm| crate::nlcs::text_class(*mm)).map(|(color, _)| color).collect();
    let mut table = PlotStyleTable::identity(NAME);
    table.description = "NLCS: text and pen colours black, object colours legible on white paper".into();
    for color in 1..=255u8 {
        let printed = if text.contains(&color) { Some([0, 0, 0]) } else { aci_to_rgb(color).map(|(r, g, b)| on_white([r, g, b])) };
        table.aci_entries[usize::from(color)].color = printed;
    }
    table
}

pub fn install() -> Result<PathBuf, String> {
    let folder = crate::gis::servers::config_dir().parent().map(|host| host.join("plotstyles")).ok_or("plotstyles")?;
    let path = folder.join(NAME);
    let bytes = table().to_bytes().map_err(|e| e.to_string())?;
    if std::fs::read(&path).is_ok_and(|there| there == bytes) {
        return Ok(path);
    }
    std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, bytes)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}
