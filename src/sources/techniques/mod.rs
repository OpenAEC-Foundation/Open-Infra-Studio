use crate::lang::tr;
use crate::sources::fetch::Technique;

macro_rules! techniques {
    ($($name:ident),+) => {
        $(mod $name;)+
        const ALL: &[(&str, &dyn Technique)] = &[$((stringify!($name), &$name::Reader)),+];
    };
}

techniques!(ogcapi_features, arcgis_layer, wfs, socrata, atom, wcs, cog, arcgis_image, height_tiles, wms, wmts, xyz, arcgis_map, file);

pub(crate) mod geotiff;

pub fn names() -> Vec<&'static str> {
    ALL.iter().map(|(name, _)| *name).collect()
}

pub fn find(name: &str) -> Result<&'static dyn Technique, String> {
    ALL.iter().find(|(known, _)| *known == name).map(|(_, technique)| *technique)
        .ok_or_else(|| format!("{name} · {} {}", tr("onbekende techniek; bekend zijn", "unknown technique; known are"), names().join(", ")))
}

pub fn recognisers() -> Vec<(&'static str, &'static dyn Technique)> {
    ALL.to_vec()
}
