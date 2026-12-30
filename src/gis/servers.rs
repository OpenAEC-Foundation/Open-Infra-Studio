use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "../../tests/support/server_saves.rs"]
mod storage_tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerKind {
    Wms,
    Wfs,
    Xyz,
}

impl ServerKind {
    pub fn label(self) -> &'static str {
        match self {
            ServerKind::Wms => "WMS",
            ServerKind::Wfs => "WFS",
            ServerKind::Xyz => crate::lang::tr("XYZ-tegels", "XYZ tiles"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapServer {
    pub id: String,
    pub kind: ServerKind,
    pub name: String,
    pub region: String,
    pub url: String,
    #[serde(default)]
    pub attribution: String,
    #[serde(default)]
    pub default_layer: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact_layer: bool,
    #[serde(default)]
    pub max_zoom: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_zoom: Option<u32>,
    #[serde(skip)]
    pub builtin: bool,
}

impl MapServer {
    pub fn credit(&self) -> String {
        let credit = if self.attribution.is_empty() { &self.name } else { &self.attribution };
        crate::lang::tr(credit, &credit.replace("OpenStreetMap-bijdragers", "OpenStreetMap contributors")).to_string()
    }
}

fn preset(id: &str, kind: ServerKind, region: &str, name: &str, url: &str, layer: &str, attribution: &str) -> MapServer {
    MapServer {
        id: id.into(),
        kind,
        name: name.into(),
        region: region.into(),
        url: url.into(),
        attribution: attribution.into(),
        default_layer: layer.into(),
        max_zoom: if kind == ServerKind::Xyz { Some(19) } else { None },
        min_zoom: None,
        exact_layer: false,
        builtin: true,
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct WorldPreset {
    pub id: String,
    pub kind: ServerKind,
    pub name: String,
    pub region_nl: String,
    pub region_en: String,
    pub country: String,
    #[serde(default)]
    pub category: String,
    pub url: String,
    pub formerly: Option<String>,
    #[serde(default)]
    pub default_layer: String,
    #[serde(default)]
    pub attribution: String,
    #[serde(default)]
    pub terms: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub coverage: String,
    #[serde(default)]
    pub crs: Vec<String>,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub verified: String,
}

pub fn world() -> &'static [WorldPreset] {
    static W: std::sync::OnceLock<Vec<WorldPreset>> = std::sync::OnceLock::new();
    W.get_or_init(|| serde_json::from_str(include_str!("../../assets/servers/world.json")).unwrap_or_default())
}

pub(crate) fn wfs_identity(address: &str, layer: &str) -> (String, Option<String>) {
    use super::http::service_identity;
    let (service, narrowed) = service_identity(address);
    for preset in world().iter().filter(|w| w.kind == ServerKind::Wfs && w.default_layer == layer) {
        if let Some(former) = &preset.formerly {
            if service_identity(&preset.url).0 == service {
                return (service_identity(former).0, narrowed);
            }
        }
    }
    (service, narrowed)
}

pub fn country(id: &str) -> Option<&'static str> {
    world().iter().find(|w| w.id == id).map(|w| w.country.as_str())
}

pub fn presets() -> Vec<MapServer> {
    use ServerKind::*;
    let mut v = builtin();
    v.extend(world().iter().map(|w| MapServer {
        id: w.id.clone(),
        kind: w.kind,
        name: w.name.clone(),
        region: crate::lang::tr(&w.region_nl, &w.region_en).to_string(),
        url: w.url.clone(),
        attribution: w.attribution.clone(),
        default_layer: w.default_layer.clone(),
        max_zoom: if w.kind == Xyz { Some(19) } else { None },
        min_zoom: None,
        exact_layer: false,
        builtin: true,
    }));
    v
}

pub(crate) fn builtin() -> Vec<MapServer> {
    use ServerKind::*;
    let nl = crate::lang::tr("Nederland", "Netherlands");
    let vl = crate::lang::tr("België (Vlaanderen)", "Belgium (Flanders)");
    let world = crate::lang::tr("Wereld", "World");
    vec![
        preset("pdok-luchtfoto", Wms, nl, "PDOK Luchtfoto RGB (actueel, 8 cm)", "https://service.pdok.nl/hwh/luchtfotorgb/wms/v1_0", "Actueel_orthoHR", "Beeldmateriaal.nl / PDOK"),
        preset("pdok-kadastralekaart-wms", Wms, nl, "PDOK Kadastrale kaart", "https://service.pdok.nl/kadaster/kadastralekaart/wms/v5_0", "Kadastralekaart", "Kadaster / PDOK"),
        preset("pdok-bag-wms", Wms, nl, "PDOK BAG (panden)", "https://service.pdok.nl/lv/bag/wms/v2_0", "pand", "Kadaster / PDOK"),
        preset("pdok-ruimtelijke-plannen-wms", Wms, nl, "PDOK Ruimtelijke plannen (enkelbestemming)", "https://service.pdok.nl/kadaster/plu/wms/v1_0", "enkelbestemming", "Kadaster / PDOK"),
        preset("pdok-top10nl-wms", Wms, nl, "PDOK TOP10NL topografie", "https://service.pdok.nl/brt/top10nl/wms/v1_0", "", "Kadaster / PDOK"),
        preset("pdok-ahn-wms", Wms, nl, "PDOK AHN hoogtebestand (DTM 0,5 m)", "https://service.pdok.nl/rws/ahn/wms/v1_0", "dtm_05m", "AHN / Rijkswaterstaat / PDOK"),
        preset("pdok-bag-wfs", Wfs, nl, "PDOK BAG — panden en verblijfsobjecten", "https://service.pdok.nl/lv/bag/wfs/v2_0", "bag:pand", "Kadaster / PDOK"),
        preset("pdok-kadastralekaart-wfs", Wfs, nl, "PDOK Kadastrale kaart — percelen", "https://service.pdok.nl/kadaster/kadastralekaart/wfs/v5_0", "kadastralekaart:Perceel", "Kadaster / PDOK"),
        preset("pdok-nwbwegen-wfs", Wfs, nl, "PDOK NWB Wegen (wegvakken, hectopunten)", "https://service.pdok.nl/rws/nwbwegen/wfs/v1_0", "nwbwegen:wegvakken", "Rijkswaterstaat / PDOK"),
        preset("pdok-nwbvaarwegen-wfs", Wfs, nl, "PDOK NWB Vaarwegen", "https://service.pdok.nl/rws/nwbvaarwegen/wfs/v1_0", "", "Rijkswaterstaat / PDOK"),
        preset("pdok-spoorwegen-wfs", Wfs, nl, "PDOK Spoorwegen (ProRail)", "https://service.pdok.nl/prorail/spoorwegen/wfs/v1_0", "spoorwegen:spooras", "ProRail / PDOK"),
        preset("pdok-bestuurlijk-wfs", Wfs, nl, "PDOK Bestuurlijke gebieden", "https://service.pdok.nl/kadaster/bestuurlijkegebieden/wfs/v1_0", "", "Kadaster / PDOK"),
        preset("pdok-natura2000-wfs", Wfs, nl, "PDOK Natura 2000", "https://service.pdok.nl/rvo/natura2000/wfs/v1_0", "", "RVO / PDOK"),
        preset("pdok-natura2000-wms", Wms, nl, "PDOK Natura 2000 (kaart)", "https://service.pdok.nl/rvo/natura2000/wms/v1_0", "natura2000", "RVO / PDOK"),
        preset("pdok-bro-geomorfologie-wms", Wms, nl, "BRO Geomorfologische kaart", "https://service.pdok.nl/bzk/bro-geomorfologischekaart/wms/v2_0", "geomorphological_area", "BRO / TNO / PDOK"),
        preset("pdok-bro-bodemkaart-wms", Wms, nl, "BRO Bodemkaart", "https://service.pdok.nl/bzk/bro-bodemkaart/wms/v1_0", "soilarea", "BRO / WUR / PDOK"),
        preset("hisgis-minuutplans-1832", Xyz, nl, "HisGIS — kadastrale minuutplans 1832", "https://geoservices.hisgis.nl/tiles/minuutplans/{z}/{x}/{y}", "", "HisGIS (Fryske Akademy / KNAW)"),
        preset("hisgis-kaart-1832", Xyz, nl, "HisGIS — kaart van 1832", "https://geoservices.hisgis.nl/wmts/osm1832/{z}/{x}/{y}.png", "", "HisGIS (Fryske Akademy / KNAW)"),
        tijdreis(1850),
        tijdreis(1900),
        tijdreis(1950),
        tijdreis(2000),
        preset("vl-ortho-wms", Wms, vl, "Digitaal Vlaanderen — Orthofoto", "https://geo.api.vlaanderen.be/OMWRGBMRVL/wms", "", "Digitaal Vlaanderen"),
        preset("vl-grb-wfs", Wfs, vl, "Digitaal Vlaanderen — GRB", "https://geo.api.vlaanderen.be/GRB/wfs", "", "Digitaal Vlaanderen"),
        preset("osm-tiles", Xyz, world, "OpenStreetMap (tegels)", "https://tile.openstreetmap.org/{z}/{x}/{y}.png", "", "© OpenStreetMap-bijdragers (ODbL)"),
        preset("terrestris-osm-wms", Wms, world, "terrestris OSM WMS", "https://ows.terrestris.de/osm/service", "OSM-WMS", "© terrestris, © OpenStreetMap-bijdragers"),
        preset("eox-s2-wms", Wms, world, "EOX Sentinel-2 cloudless (satelliet)", "https://tiles.maps.eox.at/wms", "s2cloudless-2023", "Sentinel-2 cloudless by EOX (CC BY-NC-SA 4.0)"),
        preset("nasa-gibs-wms", Wms, world, "NASA GIBS (aardobservatie)", "https://gibs.earthdata.nasa.gov/wms/epsg4326/best/wms.cgi", "BlueMarble_ShadedRelief_Bathymetry", "NASA EOSDIS GIBS"),
        preset("gebco-wms", Wms, world, "GEBCO bathymetrie", "https://wms.gebco.net/mapserv", "GEBCO_LATEST_SUB_ICE_TOPO", "GEBCO Compilation Group"),
    ]
}

pub fn config_dir() -> PathBuf {
    let base = if let Some(a) = std::env::var_os("APPDATA") {
        PathBuf::from(a)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support")
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(x)
    } else {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
    };
    base.join("OpenCADStudio").join("open-infra")
}

fn user_file() -> PathBuf {
    config_dir().join("servers.json")
}

pub fn load_user() -> Vec<MapServer> {
    read_user(&user_file()).unwrap_or_default()
}

fn distinguish_presets(servers: &mut [MapServer]) {
    let mut reserved: std::collections::HashSet<_> = servers.iter().map(|s| s.id.to_ascii_lowercase()).collect();
    if reserved.len() == servers.len() {
        return;
    }
    let mut counters = std::collections::HashMap::new();
    for server in servers {
        let key = server.id.to_ascii_lowercase();
        let n = counters.entry(key.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            while !reserved.insert(format!("{key}-{n}")) {
                *n += 1;
            }
            server.id.push_str(&format!("-{n}"));
        }
    }
}

fn read_user(path: &Path) -> Result<Vec<MapServer>, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let mut servers: Vec<MapServer> = serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))?;
            distinguish_presets(&mut servers);
            Ok(servers)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn update_user<T>(change: impl FnOnce(&mut Vec<MapServer>) -> T) -> Result<T, String> {
    let path = user_file();
    let _lock = crate::settings::hold(&path)?;
    let mut servers = read_user(&path)?;
    let result = change(&mut servers);
    distinguish_presets(&mut servers);
    write_user(&path, &servers)?;
    Ok(result)
}

pub fn save_user(servers: &[MapServer]) -> Result<(), String> {
    update_user(|user| *user = servers.to_vec())
}

fn write_user(path: &Path, servers: &[MapServer]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(servers).map_err(|e| e.to_string())?;
    crate::settings::write_private(path, json.as_bytes())
}

pub fn all() -> Vec<MapServer> {
    let mut v = presets();
    v.extend(load_user());
    v
}

#[derive(Clone, Debug, Default)]
pub struct Credits(Vec<(String, String)>);

impl Credits {
    pub fn of(url: &str, kind: ServerKind) -> Credits {
        let (service, _) = super::http::service_identity(url);
        Credits(all().iter().filter(|server| server.kind == kind && super::http::service_identity(&server.url).0 == service).map(|server| (server.default_layer.clone(), server.credit())).collect())
    }

    pub fn for_layer(&self, layer: &str) -> Option<String> {
        self.0.iter().find(|(own, _)| own.eq_ignore_ascii_case(layer)).or(self.0.first()).map(|(_, credit)| credit.clone())
    }
}

pub(crate) fn former_services() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("../../assets/servers/form-search.tsv").lines().skip(1).filter_map(|row| row.split_once('\t'))
}

pub(crate) fn replacement(id: &str) -> Option<String> {
    let (form, _) = former_services().find(|(_, words)| words.split_whitespace().next().is_some_and(|old| old.eq_ignore_ascii_case(id)))?;
    if form == "at-vienna-building" {
        return Some(crate::lang::tr_format!("Dienst {id} is vervallen. De dienst van Wenen geeft op dit moment geen antwoord.", "Service {id} has been retired. Vienna’s service is not responding at the moment."));
    }
    Some(if crate::settings::things() {
        crate::lang::tr_format!("Dienst {id} is vervallen. Gebruik GIS_SOURCE FORM={form}.", "Service {id} has been retired. Use GIS_SOURCE FORM={form}.")
    } else {
        crate::lang::tr_format!("Dienst {id} is vervallen. Het vervangende formulier {form} is in deze versie niet ingeschakeld.", "Service {id} has been retired. The replacement form {form} is not enabled in this version.")
    })
}

pub fn find(id: &str) -> Option<MapServer> {
    if let Some(year) = id.strip_prefix("topotijdreis-").and_then(|y| y.parse().ok()) {
        return Some(tijdreis(year));
    }
    all().into_iter().find(|s| s.id.eq_ignore_ascii_case(id))
}

pub fn tijdreis(year: u32) -> MapServer {
    let nl = crate::lang::tr("Nederland", "Netherlands");
    let mut s = preset(
        &format!("topotijdreis-{year}"),
        ServerKind::Xyz,
        nl,
        &format!("Topotijdreis {year} (Kadaster)"),
        &format!("https://tiles.arcgis.com/tiles/nSZVuSZjHpEZZbRo/arcgis/rest/services/Historische_tijdreis_{year}/MapServer"),
        "",
        "Kadaster / Esri Nederland (Topotijdreis)",
    );
    s.max_zoom = None;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_at_one_address_keep_their_own_credit() {
        let of = |id: &str| find(id).unwrap();
        let (parcels, railways) = (of("w-ca-bc-databc-parcelmapbc-3005"), of("w-ca-bc-databc-railwaytracks-3005"));
        let credits = Credits::of(&parcels.url, ServerKind::Wfs);
        assert_ne!(parcels.credit(), railways.credit());
        assert_eq!([&parcels, &railways].map(|server| credits.for_layer(&server.default_layer)), [&parcels, &railways].map(|server| Some(server.credit())));
        assert_eq!(Credits::of(&parcels.url, ServerKind::Wms).for_layer(&parcels.default_layer), None);
    }
}
