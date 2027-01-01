use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use super::downloads::{side_by_side, still_wanted, CONNECTIONS};
use super::http;
use super::vector::{parse_geojson, Feature};
use crate::lang::tr;

const RD_NEW: &str = "http://www.opengis.net/def/crs/EPSG/0/28992";
const PAGE: usize = 1000;
const FEATURES_PER_COLLECTION: usize = 50_000;
const SMALLEST_SPLIT_M: f64 = 60.0;

struct Job {
    collection: usize,
    area: [f64; 4],
    next_page: Option<String>,
    second_attempt: bool,
}

struct Page {
    features: Vec<(u64, Feature)>,
    next: Option<String>,
}

fn quarters([west, south, east, north]: [f64; 4]) -> [[f64; 4]; 4] {
    let (x, y) = ((west + east) / 2.0, (south + north) / 2.0);
    [[west, south, x, y], [x, south, east, y], [west, y, x, north], [x, y, east, north]]
}

pub(crate) fn first_page(base: &str, collection: &str, [west, south, east, north]: [f64; 4], filter: Option<&str>, limit: usize) -> String {
    let crs = http::encode(RD_NEW);
    let mut url = format!(
        "{}/collections/{collection}/items?f=json&limit={limit}&bbox={west},{south},{east},{north}&bbox-crs={crs}&crs={crs}",
        base.trim_end_matches('/'),
    );
    if let Some(f) = filter {
        url.push_str(&format!("&filter={}&filter-lang=cql2-text", http::encode(f)));
    }
    url
}

fn read_page(url: &str) -> Result<Page, String> {
    let json = http::get_json(url)?;
    let keys = json["features"].as_array().into_iter().flatten().map(|feature| {
        let mut hasher = DefaultHasher::new();
        feature.to_string().hash(&mut hasher);
        hasher.finish()
    });
    let next = json["links"].as_array().into_iter().flatten().find(|l| l["rel"] == "next").and_then(|l| l["href"].as_str()).map(str::to_string);
    Ok(Page { features: keys.zip(parse_geojson(&json)).collect(), next })
}

fn follow_up(job: Job, next: String) -> Vec<Job> {
    let [west, south, east, north] = job.area;
    if (east - west).max(north - south) <= SMALLEST_SPLIT_M {
        return vec![Job { next_page: Some(next), second_attempt: false, ..job }];
    }
    quarters(job.area).map(|area| Job { collection: job.collection, area, next_page: None, second_attempt: false }).into()
}

pub fn fetch_collections(base: &str, collections: &[&str], area: [f64; 4], filter: Option<&str>, progress: &dyn Fn(String)) -> Result<Vec<(String, Vec<Feature>)>, String> {
    let read = |job: &Job| match &job.next_page {
        Some(url) => read_page(url),
        None => read_page(&first_page(base, collections[job.collection], job.area, filter.filter(|_| !job.second_attempt), PAGE)),
    };
    let mut found: Vec<BTreeMap<u64, Feature>> = collections.iter().map(|_| BTreeMap::new()).collect();
    let whole_area = (0..collections.len()).map(|collection| Job { collection, area, next_page: None, second_attempt: false }).collect();
    side_by_side(CONNECTIONS, whole_area, read, |job, page| still_wanted().and_then(|()| match page {
        Ok(page) => {
            let (name, features) = (collections[job.collection], &mut found[job.collection]);
            features.extend(page.features);
            progress(crate::lang::tr_format!("{name}: {} objecten…", "{name}: {} objects…", features.len()));
            if features.len() > FEATURES_PER_COLLECTION {
                return Err(format!(
                    "{name}: {} {FEATURES_PER_COLLECTION} {}",
                    tr("meer dan", "more than"),
                    tr("objecten in dit gebied; kies een kleiner gebied", "objects in this area; choose a smaller area"),
                ));
            }
            Ok(page.next.map_or_else(Vec::new, |next| follow_up(job, next)))
        }
        Err(_) if !job.second_attempt => Ok(vec![Job { second_attempt: true, ..job }]),
        Err(e) => Err(e),
    }))?;
    Ok(collections.iter().zip(found).map(|(name, features)| (name.to_string(), features.into_values().collect())).collect())
}
