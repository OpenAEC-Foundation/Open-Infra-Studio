use crate::lang::tr;
use crate::sources::fetch::Technique;

macro_rules! techniques {
    ($($name:ident),+) => {
        $(pub(crate) mod $name;)+
        const ALL: &[(&str, &dyn Technique)] = &[$((stringify!($name), &$name::Reader)),+];
    };
}

techniques!(ogcapi_features, i3s, arcgis_layer, wfs, socrata, opendatasoft, atom, wcs, parquet, cog, arcgis_image, height_tiles, wms, wmts, xyz, arcgis_map, area_in_address, overpass, points, file);

pub const POINTS: &str = "points";
pub const AREA_IN_ADDRESS: &str = "area_in_address";

mod arcgis;
mod geopackage;
mod listing;
pub(crate) mod located;
pub use listing::folder as folder_of;
mod pages;
mod placemark;
mod ranges;
pub(crate) mod geotiff;
mod zipped;

pub fn names() -> Vec<&'static str> {
    ALL.iter().map(|(name, _)| *name).collect()
}

pub fn find(name: &str) -> Result<&'static dyn Technique, String> {
    ALL.iter().find(|(known, _)| *known == name).map(|(_, technique)| *technique)
        .ok_or_else(|| format!("{name} · {} {}", tr("onbekende techniek; bekend zijn", "unknown technique; known are"), names().join(", ")))
}

pub fn reading(format: &str) -> Option<&'static str> {
    let said = format.trim().trim_start_matches('.').to_ascii_lowercase();
    ALL.iter().find(|(_, technique)| technique.formats().contains(&said.as_str())).map(|(name, _)| *name)
}

pub fn may_list_files(technique: &str) -> bool {
    [AREA_IN_ADDRESS, "ogcapi_features"].contains(&technique)
}

pub fn takes_the_whole_address(address: &str) -> bool {
    recognisers().into_iter().find(|(_, technique)| technique.recognise(address, None).is_some()).is_some_and(|(name, _)| name == AREA_IN_ADDRESS)
}

pub fn recognisers() -> Vec<(&'static str, &'static dyn Technique)> {
    ALL.to_vec()
}
