use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};

use super::http;
use super::vector::{parse_geojson, Feature};

const RD_NEW: &str = "http://www.opengis.net/def/crs/EPSG/0/28992";
const PAGE: usize = 1000;
const FEATURES_PER_COLLECTION: usize = 50_000;
const CONNECTIONS: usize = 6;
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

fn first_page(base: &str, collection: &str, [west, south, east, north]: [f64; 4], filter: Option<&str>) -> String {
    let crs = http::encode(RD_NEW);
    let mut url = format!(
        "{}/collections/{collection}/items?f=json&limit={PAGE}&bbox={west},{south},{east},{north}&bbox-crs={crs}&crs={crs}",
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
        return vec![Job { next_page: Some(next), ..job }];
    }
    quarters(job.area).map(|area| Job { collection: job.collection, area, next_page: None, second_attempt: false }).into()
}

pub fn fetch_collections(base: &str, collections: &[&str], area: [f64; 4], filter: Option<&str>, progress: &dyn Fn(String)) -> Result<Vec<(String, Vec<Feature>)>, String> {
    let read = |job: &Job| match &job.next_page {
        Some(url) => read_page(url),
        None => read_page(&first_page(base, collections[job.collection], job.area, filter.filter(|_| !job.second_attempt))),
    };
    let mut found: Vec<BTreeMap<u64, Feature>> = collections.iter().map(|_| BTreeMap::new()).collect();
    let (jobs, waiting) = mpsc::channel::<Job>();
    let waiting = Mutex::new(waiting);
    let abandoned = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<(), String> {
        let jobs = jobs;
        let (answers, answered) = mpsc::channel();
        for _ in 0..CONNECTIONS {
            let (answers, waiting, read, abandoned) = (answers.clone(), &waiting, &read, &abandoned);
            scope.spawn(move || loop {
                let Ok(job) = waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv() else { break };
                if abandoned.load(Ordering::Relaxed) {
                    break;
                }
                let page = read(&job);
                if answers.send((job, page)).is_err() {
                    break;
                }
            });
        }
        drop(answers);
        let mut follow_ups: Vec<Job> = (0..collections.len()).map(|collection| Job { collection, area, next_page: None, second_attempt: false }).collect();
        let mut open = 0;
        loop {
            for job in follow_ups.drain(..) {
                open += 1;
                let _ = jobs.send(job);
            }
            if open == 0 {
                return Ok(());
            }
            let (job, page) = answered.recv().map_err(|e| e.to_string())?;
            open -= 1;
            match page {
                Ok(page) => {
                    let (name, features) = (collections[job.collection], &mut found[job.collection]);
                    features.extend(page.features);
                    progress(format!("{name}: {} objecten…", features.len()));
                    if let Some(next) = page.next.filter(|_| features.len() < FEATURES_PER_COLLECTION) {
                        follow_ups = follow_up(job, next);
                    }
                }
                Err(_) if !job.second_attempt => follow_ups.push(Job { next_page: None, second_attempt: true, ..job }),
                Err(e) => {
                    abandoned.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
    })?;
    Ok(collections.iter().zip(found).map(|(name, features)| (name.to_string(), features.into_values().take(FEATURES_PER_COLLECTION).collect())).collect())
}
