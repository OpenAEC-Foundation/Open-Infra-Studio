use super::http::{Caller, Error};
use super::tilegrid::{Level, TileGrid};

pub fn is_tile_cache(url: &str) -> bool {
    (url.contains("/MapServer") || url.contains("/ImageServer")) && !url.contains("{z}")
}

fn standard(wkid: u64) -> u64 {
    match wkid {
        102100 | 102113 | 900913 => 3857,
        w => w,
    }
}

pub fn wkid_crs(wkid: u64) -> String {
    format!("EPSG:{}", standard(wkid))
}

pub(crate) fn number_of(sr: &serde_json::Value) -> Option<u32> {
    ["latestWkid", "wkid"].into_iter().find_map(|k| {
        let n = sr[k].as_u64().filter(|n| *n != 0)?;
        u32::try_from(standard(n)).ok()
    })
}

pub(crate) fn system_of(sr: &serde_json::Value) -> Option<String> {
    number_of(sr).map(|n| wkid_crs(n.into())).or_else(|| {
        ["wkt2", "wkt"].into_iter().find_map(|k| super::files::crs_from_wkt(sr[k].as_str()?))
    })
}

pub(crate) fn service_system(json: &serde_json::Value) -> Option<(String, Option<u32>)> {
    [&json["spatialReference"], &json["extent"]["spatialReference"], &json["fullExtent"]["spatialReference"], &json["tileInfo"]["spatialReference"]]
        .into_iter().find_map(|sr| Some((system_of(sr)?, number_of(sr))))
}

pub fn grid(caller: &Caller, url: &str) -> Result<TileGrid, Error> {
    let base = url.split('?').next().unwrap_or(url).trim_end_matches('/').to_string();
    let service = match caller.get_json(&format!("{base}?f=json"))? {
        refused if refused.get("error").is_some() => caller.get_json(&format!("{base}?f=pjson"))?,
        service => service,
    };
    Ok(grid_of(&base, &service)?)
}

pub fn grid_of(base: &str, service: &serde_json::Value) -> Result<TileGrid, String> {
    let t = &service["tileInfo"];
    let crs = system_of(&t["spatialReference"]).or_else(|| service_system(service).map(|(code, _)| code))
        .ok_or(crate::lang::tr("ArcGIS: geen stelsel voor de tegels", "ArcGIS: no tile coordinate system"))?;
    let origin = [t["origin"]["x"].as_f64().unwrap_or(0.0), t["origin"]["y"].as_f64().unwrap_or(0.0)];
    let tile = [t["cols"].as_u64().unwrap_or(256) as u32, t["rows"].as_u64().unwrap_or(256) as u32];
    let mut levels: Vec<Level> = t["lods"].as_array().into_iter().flatten()
        .filter_map(|l| Some(Level { id: l["level"].as_u64()?.to_string(), resolution: l["resolution"].as_f64()?, origin, tile, matrix: None }))
        .collect();
    if levels.is_empty() {
        return Err(crate::lang::tr("ArcGIS: tegelcache zonder niveaus", "ArcGIS: tile cache without levels").into());
    }
    let allowed = service["minLOD"].as_u64().unwrap_or(0)..=service["maxLOD"].as_u64().unwrap_or(u64::MAX);
    let available = |level: &Level| level.id.parse::<u64>().is_ok_and(|id| allowed.contains(&id));
    if levels.iter().any(available) {
        levels.retain(available);
    }
    let base = base.to_owned();
    Ok(TileGrid { crs, levels, blank_is_missing: true, url: Box::new(move |level, row, col| format!("{base}/tile/{}/{row}/{col}", level.id)) })
}

pub fn finest_level(caller: &Caller, url: &str) -> Result<(String, f64), Error> {
    let grid = grid(caller, url)?;
    let finest = grid.finest();
    Ok((grid.crs, finest))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tile_cache_urls() {
        assert!(super::is_tile_cache("https://tiles.arcgis.com/tiles/nSZVuSZjHpEZZbRo/arcgis/rest/services/Historische_tijdreis_1900/MapServer"));
        assert!(!super::is_tile_cache("https://tile.openstreetmap.org/{z}/{x}/{y}.png"));
    }
}
