use super::http::{Caller, Error};
use super::tilegrid::{Level, TileGrid};

pub fn is_tile_cache(url: &str) -> bool {
    (url.contains("/MapServer") || url.contains("/ImageServer")) && !url.contains("{z}")
}

pub fn wkid_crs(wkid: u64) -> String {
    match wkid {
        102100 | 102113 | 900913 => "EPSG:3857".to_string(),
        w => format!("EPSG:{w}"),
    }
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
    let wkid = t["spatialReference"]["latestWkid"].as_u64().or_else(|| t["spatialReference"]["wkid"].as_u64()).ok_or(crate::lang::tr("ArcGIS: geen tegelcache (tileInfo ontbreekt)", "ArcGIS: no tile cache (tileInfo is missing)"))?;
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
    Ok(TileGrid { crs: wkid_crs(wkid), levels, blank_is_missing: true, url: Box::new(move |level, row, col| format!("{base}/tile/{}/{row}/{col}", level.id)) })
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
