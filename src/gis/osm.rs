//! OpenStreetMap themes — worldwide buildings, roads, rail, water, civil
//! structures, land use, utilities, fences and house numbers. Themes in the
//! OpenMapTiles schema come from OpenFreeMap's vector tiles
//! ([`super::openfreemap`]); the others, and all of them when the tiles cannot
//! be fetched, from the Overpass API.

use serde_json::Value;

use super::http;
use super::site::Site;
use super::vector::Feature;
use crate::lang::Lang;

pub struct Theme {
    pub id: &'static str,
    pub label: &'static str,
    pub label_en: &'static str,
    pub layer: &'static str,
    /// ACI colour index for the layer.
    pub aci: i16,
    /// Overpass statements; `{bbox}` is replaced by the site extent.
    pub query: &'static str,
    pub label_tag: Option<&'static str>,
    pub default_on: bool,
    matcher: fn(&serde_json::Map<String, Value>, &str) -> bool,
}

impl Theme {
    pub fn matches(&self, tags: &serde_json::Map<String, Value>, kind: &str) -> bool {
        (self.matcher)(tags, kind)
    }
}

fn tag<'a>(t: &'a serde_json::Map<String, Value>, k: &str) -> &'a str {
    t.get(k).and_then(Value::as_str).unwrap_or("")
}

pub const THEMES: &[Theme] = &[
    Theme { id: "gebouwen", label: "Gebouwen", label_en: "Buildings", layer: "OSM-GEBOUWEN", aci: 30, default_on: true, label_tag: None,
        query: r#"way["building"]({bbox});relation["building"]({bbox});"#,
        matcher: |t, _| !tag(t, "building").is_empty() },
    Theme { id: "wegen", label: "Wegen en paden", label_en: "Roads and paths", layer: "OSM-WEGEN", aci: 2, default_on: true, label_tag: Some("name"),
        query: r#"way["highway"]({bbox});"#,
        matcher: |t, _| !tag(t, "highway").is_empty() },
    Theme { id: "spoor", label: "Spoor, tram en metro", label_en: "Rail, tram and metro", layer: "OSM-SPOOR", aci: 6, default_on: true, label_tag: None,
        query: r#"way["railway"~"^(rail|tram|light_rail|subway|narrow_gauge|monorail)$"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "railway"), "rail" | "tram" | "light_rail" | "subway" | "narrow_gauge" | "monorail") },
    Theme { id: "water", label: "Water en waterlopen", label_en: "Water and waterways", layer: "OSM-WATER", aci: 5, default_on: true, label_tag: Some("name"),
        query: r#"way["waterway"]({bbox});way["natural"="water"]({bbox});relation["natural"="water"]({bbox});"#,
        matcher: |t, _| !tag(t, "waterway").is_empty() || tag(t, "natural") == "water" },
    Theme { id: "kunstwerken", label: "Kunstwerken (bruggen, tunnels, viaducten)", label_en: "Structures (bridges, tunnels, viaducts)", layer: "OSM-KUNSTWERKEN", aci: 1, default_on: false, label_tag: Some("name"),
        query: r#"way["man_made"="bridge"]({bbox});way["bridge"]["bridge"!="no"]({bbox});way["tunnel"]["tunnel"!="no"]({bbox});"#,
        matcher: |t, _| tag(t, "man_made") == "bridge" || !matches!(tag(t, "bridge"), "" | "no") || !matches!(tag(t, "tunnel"), "" | "no") },
    Theme { id: "landgebruik", label: "Landgebruik", label_en: "Land use", layer: "OSM-LANDGEBRUIK", aci: 3, default_on: false, label_tag: None,
        query: r#"way["landuse"]({bbox});relation["landuse"]({bbox});"#,
        matcher: |t, _| !tag(t, "landuse").is_empty() },
    Theme { id: "leidingen", label: "Kabels en leidingen (hoogspanning, pijpleidingen)", label_en: "Cables and utilities (power lines, pipelines)", layer: "OSM-KABELS-LEIDINGEN", aci: 9, default_on: false, label_tag: None,
        query: r#"way["power"~"^(line|minor_line|cable)$"]({bbox});way["man_made"="pipeline"]({bbox});node["power"="tower"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "power"), "line" | "minor_line" | "cable" | "tower") || tag(t, "man_made") == "pipeline" },
    Theme { id: "grenzen", label: "Terreingrenzen, hekken en keerwanden", label_en: "Boundaries, fences and retaining walls", layer: "OSM-GRENZEN", aci: 4, default_on: false, label_tag: None,
        query: r#"way["barrier"~"^(fence|wall|hedge|retaining_wall|guard_rail)$"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "barrier"), "fence" | "wall" | "hedge" | "retaining_wall" | "guard_rail") },
    Theme { id: "huisnummers", label: "Huisnummers", label_en: "House numbers", layer: "OSM-ADRESSEN", aci: 8, default_on: false, label_tag: Some("addr:housenumber"),
        query: r#"node["addr:housenumber"]({bbox});"#,
        matcher: |t, kind| kind == "node" && !tag(t, "addr:housenumber").is_empty() },
];

/// Overpass servers, tried in this order. The main instance first, by its
/// own name (DNS round robin over its two servers). Its two servers by name
/// next: when one is at capacity, round robin keeps sending us back to it,
/// and the Overpass manual allows addressing them directly for exactly that
/// case. Then VK Maps (worldwide, current data, no stated limits).
/// Checked 30 Nov 2026: overpass.private.coffee (formerly
/// overpass.kumi.systems, same machine) serves data of 31 May 2026 and is left
/// out; overpass.openstreetmap.fr answers but its operator lists it as
/// stopped since 2022, so it is not used.
const SERVERS: &[&str] = &[
    "https://overpass-api.de/api/interpreter",
    "https://z.overpass-api.de/api/interpreter",
    "https://lz4.overpass-api.de/api/interpreter",
    "https://maps.mail.ru/osm/tools/overpass/api/interpreter",
];

/// Server-side limit (`[timeout:]`): about twice what an import of a few
/// square kilometres takes on the main instance. A smaller value also gets a
/// query admitted sooner on a busy server.
const QUERY_TIMEOUT_S: u64 = 90;
/// Client timeout per attempt: the server's limit plus queueing and transfer.
const ATTEMPT_TIMEOUT_S: u64 = QUERY_TIMEOUT_S + 25;
/// Attempts per server, the first included.
const MAX_TRIES: usize = 3;
/// A `Retry-After` longer than this is not waited for.
const MAX_WAIT_S: u64 = 120;
/// No retry starts later than this after the first request.
const DEADLINE_S: u64 = 480;
/// Data older than this means the server's replication has stopped.
const STALE_DAYS: i64 = 7;
// The client outwaits the server's own limit, and a first round in which
// every server times out still ends before the deadline for retries.
const _: () = assert!(ATTEMPT_TIMEOUT_S > QUERY_TIMEOUT_S && SERVERS.len() as u64 * ATTEMPT_TIMEOUT_S <= DEADLINE_S);

/// Why one attempt on one server gave no usable data.
#[derive(Clone, Debug, PartialEq)]
enum Failure {
    Status { code: u16, retry_after: Option<u64> },
    Timeout,
    Dns,
    Connect(String),
    /// Date of the server's data.
    Stale(String),
    /// Overpass's own error remark (query timed out, out of memory).
    Remark(String),
    Invalid,
}

impl Failure {
    /// Seconds to wait before trying this server again after its `tries`-th
    /// failure, or `None` when another try there is pointless: a timeout or a
    /// server error would recur, a missing host or stale data stays so.
    /// Overload is retried with exponential backoff, as the main instance asks;
    /// after a 429 the OSM wiki asks for at least 30 s.
    fn backoff(&self, tries: usize) -> Option<u64> {
        let base = match self {
            Failure::Status { code: 429, .. } => 30,
            Failure::Status { code: 502..=504, .. } | Failure::Connect(_) => 10,
            _ => return None,
        };
        match self {
            Failure::Status { retry_after: Some(s), .. } => (*s <= MAX_WAIT_S).then_some((*s).max(1)),
            _ => Some(base << (tries.max(1) - 1)),
        }
    }

    fn describe(&self, lang: Lang) -> String {
        let nl = lang == Lang::Nl;
        match self {
            Failure::Status { code, retry_after } => {
                let what = match (code, nl) {
                    (429, true) => " (te veel verzoeken)",
                    (429, false) => " (too many requests)",
                    (502 | 503, true) => " (server vol)",
                    (502 | 503, false) => " (server at capacity)",
                    (504, true) => " (wachtrij vol of time-out)",
                    (504, false) => " (queue full or timed out)",
                    _ => "",
                };
                let after = match (retry_after, nl) {
                    (Some(s), true) => format!(", opnieuw proberen na {s} s"),
                    (Some(s), false) => format!(", retry after {s} s"),
                    (None, _) => String::new(),
                };
                format!("HTTP {code}{what}{after}")
            }
            Failure::Timeout if nl => format!("geen antwoord binnen {ATTEMPT_TIMEOUT_S} s"),
            Failure::Timeout => format!("no answer within {ATTEMPT_TIMEOUT_S} s"),
            Failure::Dns if nl => "servernaam onbekend (DNS)".into(),
            Failure::Dns => "unknown host name (DNS)".into(),
            Failure::Connect(e) if nl => format!("verbinding mislukt ({e})"),
            Failure::Connect(e) => format!("connection failed ({e})"),
            Failure::Stale(date) if nl => format!("verouderde gegevens (stand {date})"),
            Failure::Stale(date) => format!("stale data (as of {date})"),
            Failure::Remark(r) if nl => format!("serverfout: {r}"),
            Failure::Remark(r) => format!("server error: {r}"),
            Failure::Invalid if nl => "ongeldig antwoord".into(),
            Failure::Invalid => "invalid answer".into(),
        }
    }
}

/// The attempts so far, per server, with the second (counted from the first
/// request) each one failed.
struct Attempts {
    failed: Vec<Vec<(Failure, u64)>>,
}

impl Attempts {
    fn new(servers: usize) -> Self {
        Attempts { failed: vec![Vec::new(); servers] }
    }

    /// The next server to try and how long to wait first: every server once,
    /// in order; then whichever retryable server is ready first, until each has
    /// had [`MAX_TRIES`] or the next retry would start after [`DEADLINE_S`].
    fn next(&self, now: u64) -> Option<(usize, u64)> {
        if let Some(i) = self.failed.iter().position(Vec::is_empty) {
            return Some((i, 0));
        }
        self.failed
            .iter()
            .enumerate()
            .filter(|(_, f)| f.len() < MAX_TRIES)
            .filter_map(|(i, f)| {
                let (last, at) = f.last()?;
                // Not before now: a server may become ready during a long
                // request on another one.
                Some(((at + last.backoff(f.len())?).max(now), i))
            })
            .filter(|(ready, _)| *ready <= DEADLINE_S)
            .min()
            .map(|(ready, i)| (i, ready.saturating_sub(now)))
    }

    fn record(&mut self, server: usize, failure: Failure, at: u64) {
        self.failed[server].push((failure, at));
    }

    /// Every server and what went wrong there, for the final error.
    fn report(&self, servers: &[&str], lang: Lang) -> String {
        let per_server: Vec<String> = servers
            .iter()
            .zip(&self.failed)
            .filter(|(_, f)| !f.is_empty())
            .map(|(url, f)| {
                let reasons: Vec<String> = f.iter().map(|(x, _)| x.describe(lang)).collect();
                format!("{}: {}", host(url), reasons.join(", "))
            })
            .collect();
        match lang {
            Lang::Nl => format!("OpenStreetMap (Overpass): geen enkele server gaf bruikbare gegevens — probeer het later opnieuw. {}.", per_server.join("; ")),
            Lang::En => format!("OpenStreetMap (Overpass): no server returned usable data — please try again later. {}.", per_server.join("; ")),
        }
    }
}

fn host(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or(url)
}

/// Judge one server's answer: the JSON, or why it is not usable.
fn judge(answer: Result<http::Answer, http::Transport>, now: chrono::DateTime<chrono::Utc>) -> Result<Value, Failure> {
    let a = answer.map_err(|t| match t {
        http::Transport::Timeout => Failure::Timeout,
        http::Transport::HostNotFound => Failure::Dns,
        http::Transport::Other(e) => Failure::Connect(e),
    })?;
    if !(200..300).contains(&a.status) {
        return Err(Failure::Status { code: a.status, retry_after: a.retry_after });
    }
    let json: Value = serde_json::from_slice(&a.body).map_err(|_| Failure::Invalid)?;
    if let Some(remark) = json["remark"].as_str().filter(|r| r.contains("error") || r.contains("timed out")) {
        return Err(Failure::Remark(remark.trim().to_string()));
    }
    // No elements array is no answer; an empty one is.
    if !json["elements"].is_array() {
        return Err(Failure::Invalid);
    }
    let stamp = json["osm3s"]["timestamp_osm_base"].as_str().unwrap_or("");
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(stamp) {
        if now.signed_duration_since(t) > chrono::Duration::days(STALE_DAYS) {
            return Err(Failure::Stale(t.format("%Y-%m-%d").to_string()));
        }
    }
    Ok(json)
}

fn coords(geom: &Value) -> Vec<[f64; 2]> {
    geom.as_array()
        .map(|a| a.iter().filter_map(|g| Some([g["lon"].as_f64()?, g["lat"].as_f64()?])).collect())
        .unwrap_or_default()
}

fn to_feature(el: &Value) -> Option<Feature> {
    let mut f = Feature { props: el["tags"].as_object().cloned().unwrap_or_default(), ..Default::default() };
    match el["type"].as_str()? {
        "node" => f.points.push([el["lon"].as_f64()?, el["lat"].as_f64()?]),
        "way" => {
            let c = coords(&el["geometry"]);
            if c.len() < 2 {
                return None;
            }
            let closed = c.len() > 3 && c.first() == c.last();
            f.lines.push((c, closed));
        }
        "relation" => {
            for m in el["members"].as_array()? {
                let c = coords(&m["geometry"]);
                if c.len() > 1 {
                    let closed = c.len() > 3 && c.first() == c.last();
                    f.lines.push((c, closed));
                }
            }
            if f.lines.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(f)
}

/// Features per chosen theme and where they came from.
pub struct Fetched {
    /// Same order as the themes asked for.
    pub per_theme: Vec<Vec<Feature>>,
    pub from_tiles: bool,
    pub from_overpass: bool,
}

impl Fetched {
    /// The attribution the sources ask for.
    pub fn attribution(&self, lang: Lang) -> String {
        let osm = match lang {
            Lang::Nl => "© OpenStreetMap-bijdragers, ODbL",
            Lang::En => "© OpenStreetMap contributors, ODbL",
        };
        if self.from_tiles { format!("{}; {osm}", super::openfreemap::ATTRIBUTION) } else { osm.to_string() }
    }
}

/// Fetch the chosen themes: from the vector tiles where they have them whole,
/// the rest (and everything, if the tiles fail) from Overpass. `whole`: the
/// import is not clipped to the site, so features must be complete.
pub fn fetch(site: &Site, themes: &[&Theme], whole: bool, progress: &dyn Fn(String)) -> Result<Fetched, String> {
    let lang = crate::lang::current();
    let mut out = Fetched { per_theme: themes.iter().map(|_| Vec::new()).collect(), from_tiles: false, from_overpass: false };
    let (tiled, mut rest): (Vec<usize>, Vec<usize>) = (0..themes.len()).partition(|&i| super::openfreemap::covers(themes[i].id));
    let mut tiles_error = None;
    if !tiled.is_empty() {
        progress(match lang {
            Lang::Nl => "OpenStreetMap ophalen via OpenFreeMap…".to_string(),
            Lang::En => "Fetching OpenStreetMap via OpenFreeMap…".to_string(),
        });
        let ids: Vec<&str> = tiled.iter().map(|&i| themes[i].id).collect();
        match super::openfreemap::fetch(site.bbox_lonlat()?, &ids, whole, progress) {
            Ok(t) => {
                for (i, f) in tiled.iter().zip(t.per_theme) {
                    if t.unsure.contains(&themes[*i].id) {
                        rest.push(*i);
                    } else {
                        out.per_theme[*i] = f;
                        out.from_tiles = true;
                    }
                }
                rest.sort_unstable();
                if !t.unsure.is_empty() {
                    // Reported with Overpass's error, should that fail too.
                    tiles_error = t.padding_error;
                    let names: Vec<&str> = t.unsure.iter().filter_map(|id| themes.iter().find(|th| th.id == *id)).map(|th| crate::lang::tr(th.label, th.label_en)).collect();
                    progress(match lang {
                        Lang::Nl => format!("{} niet volledig in de OpenFreeMap-tegels; verder via Overpass…", names.join(", ")),
                        Lang::En => format!("{} not complete in the OpenFreeMap tiles; continuing via Overpass…", names.join(", ")),
                    });
                }
            }
            Err(e) => {
                progress(match lang {
                    Lang::Nl => format!("OpenFreeMap niet bereikbaar ({e}); verder via Overpass…"),
                    Lang::En => format!("OpenFreeMap unavailable ({e}); continuing via Overpass…"),
                });
                rest.extend(tiled);
                rest.sort_unstable();
                tiles_error = Some(e);
            }
        }
    }
    if !rest.is_empty() {
        let sub: Vec<&Theme> = rest.iter().map(|&i| themes[i]).collect();
        let per = fetch_overpass(site, &sub, progress).map_err(|e| match &tiles_error {
            Some(t) => format!("{e} (OpenFreeMap: {t})"),
            None => e,
        })?;
        for (i, f) in rest.iter().zip(per) {
            out.per_theme[*i] = f;
        }
        out.from_overpass = true;
    }
    Ok(out)
}

/// One combined Overpass query for all chosen themes (kinder to the public
/// servers); the result is sorted per theme on the client.
fn fetch_overpass(site: &Site, themes: &[&Theme], progress: &dyn Fn(String)) -> Result<Vec<Vec<Feature>>, String> {
    let [w, s, e, n] = site.bbox_lonlat()?;
    let bbox = format!("{s:.7},{w:.7},{n:.7},{e:.7}");
    let statements: String = themes.iter().map(|t| t.query.replace("{bbox}", &bbox)).collect();
    let query = format!("[out:json][timeout:{QUERY_TIMEOUT_S}];({statements});out geom;");
    let lang = crate::lang::current();
    let start = std::time::Instant::now();
    let mut attempts = Attempts::new(SERVERS.len());
    let json = loop {
        let Some((i, wait)) = attempts.next(start.elapsed().as_secs()) else {
            return Err(attempts.report(SERVERS, lang));
        };
        let h = host(SERVERS[i]);
        if wait > 0 {
            let why = attempts.failed[i].last().map(|(f, _)| f.describe(lang)).unwrap_or_default();
            progress(match lang {
                Lang::Nl => format!("{h}: {why}; opnieuw over {wait} s…"),
                Lang::En => format!("{h}: {why}; retrying in {wait} s…"),
            });
            std::thread::sleep(std::time::Duration::from_secs(wait));
        }
        progress(match lang {
            Lang::Nl => format!("OpenStreetMap ophalen via {h}… (kan even duren)"),
            Lang::En => format!("Fetching OpenStreetMap via {h}… (may take a while)"),
        });
        match judge(http::post_form(SERVERS[i], &[("data", &query)], ATTEMPT_TIMEOUT_S), chrono::Utc::now()) {
            Ok(json) => break json,
            Err(f) => attempts.record(i, f, start.elapsed().as_secs()),
        }
    };
    let mut out: Vec<Vec<Feature>> = themes.iter().map(|_| Vec::new()).collect();
    for el in json["elements"].as_array().cloned().unwrap_or_default() {
        let empty = serde_json::Map::new();
        let tags = el["tags"].as_object().unwrap_or(&empty);
        let kind = el["type"].as_str().unwrap_or("");
        let hits: Vec<usize> = themes.iter().enumerate().filter(|(_, t)| t.matches(tags, kind)).map(|(i, _)| i).collect();
        if hits.is_empty() {
            continue;
        }
        if let Some(f) = to_feature(&el) {
            for i in hits {
                out[i].push(f.clone());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> Failure {
        Failure::Status { code, retry_after: None }
    }

    #[test]
    fn every_server_once_in_order_first() {
        let mut a = Attempts::new(4);
        for i in 0..4 {
            assert_eq!(a.next(i as u64), Some((i, 0)));
            a.record(i, Failure::Dns, i as u64);
        }
        // Nothing worth retrying: a missing host stays missing.
        assert_eq!(a.next(4), None);
    }

    #[test]
    fn overload_backs_off_exponentially_and_stops_after_max_tries() {
        let mut a = Attempts::new(2);
        a.record(0, status(502), 0);
        a.record(1, Failure::Timeout, 115);
        // 502 at t=0: ready again at 10 s, long past by now.
        assert_eq!(a.next(115), Some((0, 0)));
        a.record(0, status(504), 116);
        // Second failure: 20 s.
        assert_eq!(a.next(116), Some((0, 20)));
        a.record(0, status(502), 136);
        assert_eq!(a.failed[0].len(), MAX_TRIES);
        assert_eq!(a.next(136), None);
    }

    #[test]
    fn too_many_requests_waits_at_least_thirty_seconds() {
        let mut a = Attempts::new(1);
        a.record(0, status(429), 0);
        assert_eq!(a.next(1), Some((0, 29)));
        a.record(0, status(429), 30);
        assert_eq!(a.next(30), Some((0, 60)));
    }

    #[test]
    fn retry_after_is_honoured_up_to_a_limit() {
        let mut a = Attempts::new(2);
        a.record(0, Failure::Status { code: 503, retry_after: Some(45) }, 0);
        a.record(1, Failure::Status { code: 429, retry_after: Some(600) }, 0);
        assert_eq!(a.next(0), Some((0, 45)));
        a.record(0, Failure::Status { code: 503, retry_after: Some(600) }, 45);
        assert_eq!(a.next(45), None);
    }

    #[test]
    fn earliest_ready_server_goes_first() {
        let mut a = Attempts::new(3);
        a.record(0, status(429), 0); // ready at 30
        a.record(1, status(502), 2); // ready at 12
        a.record(2, Failure::Connect("reset".into()), 3); // ready at 13
        assert_eq!(a.next(5), Some((1, 7)));
    }

    #[test]
    fn no_retry_starts_after_the_deadline() {
        let mut a = Attempts::new(1);
        a.record(0, status(502), DEADLINE_S - 5);
        assert_eq!(a.next(DEADLINE_S - 5), None);
    }

    #[test]
    fn a_retry_ready_during_a_long_request_still_keeps_the_deadline() {
        // Ready at 465, but another server's request ran until 570.
        let mut a = Attempts::new(1);
        a.record(0, status(502), 455);
        assert_eq!(a.next(460), Some((0, 5)));
        assert_eq!(a.next(470), Some((0, 0)));
        assert_eq!(a.next(DEADLINE_S), Some((0, 0)));
        assert_eq!(a.next(570), None);
    }

    #[test]
    fn report_names_every_server_and_reason_in_both_languages() {
        let servers = ["https://a.example/api/interpreter", "https://b.example/api/interpreter", "https://c.example/x/api/interpreter", "https://d.example/api/interpreter"];
        let mut a = Attempts::new(4);
        a.record(0, status(502), 0);
        a.record(0, Failure::Status { code: 429, retry_after: Some(40) }, 10);
        a.record(1, Failure::Timeout, 125);
        a.record(2, Failure::Dns, 125);
        a.record(3, Failure::Stale("2026-05-31".into()), 130);
        assert_eq!(
            a.report(&servers, Lang::Nl),
            format!(
                "OpenStreetMap (Overpass): geen enkele server gaf bruikbare gegevens — probeer het later opnieuw. \
                 a.example: HTTP 502 (server vol), HTTP 429 (te veel verzoeken), opnieuw proberen na 40 s; \
                 b.example: geen antwoord binnen {ATTEMPT_TIMEOUT_S} s; c.example: servernaam onbekend (DNS); \
                 d.example: verouderde gegevens (stand 2026-05-31)."
            )
        );
        assert_eq!(
            a.report(&servers, Lang::En),
            format!(
                "OpenStreetMap (Overpass): no server returned usable data — please try again later. \
                 a.example: HTTP 502 (server at capacity), HTTP 429 (too many requests), retry after 40 s; \
                 b.example: no answer within {ATTEMPT_TIMEOUT_S} s; c.example: unknown host name (DNS); \
                 d.example: stale data (as of 2026-05-31)."
            )
        );
    }

    fn ok(body: &str) -> Result<http::Answer, http::Transport> {
        Ok(http::Answer { status: 200, retry_after: None, body: body.as_bytes().to_vec() })
    }

    #[test]
    fn answers_are_judged() {
        let today = chrono::DateTime::parse_from_rfc3339("2026-11-30T23:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let fresh = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[]}"#;
        assert!(judge(ok(fresh), today).is_ok());
        let stale = r#"{"osm3s":{"timestamp_osm_base":"2026-05-31T22:37:44Z"},"elements":[]}"#;
        assert_eq!(judge(ok(stale), today).unwrap_err(), Failure::Stale("2026-05-31".into()));
        let remark = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[],"remark":"runtime error: Query timed out in \"query\" at line 1 after 91 seconds."}"#;
        assert!(matches!(judge(ok(remark), today), Err(Failure::Remark(r)) if r.contains("timed out")));
        assert_eq!(judge(ok("<html>"), today).unwrap_err(), Failure::Invalid);
        // A 200 without an elements array is not an empty result.
        assert_eq!(judge(ok("{}"), today).unwrap_err(), Failure::Invalid);
        // Seven days old is still fresh; an impossible date is not judged.
        assert!(judge(ok(r#"{"osm3s":{"timestamp_osm_base":"2026-11-23T23:00:00Z"},"elements":[]}"#), today).is_ok());
        assert!(judge(ok(r#"{"osm3s":{"timestamp_osm_base":"2026-11-31T00:00:00Z"},"elements":[]}"#), today).is_ok());
        let busy = Ok(http::Answer { status: 429, retry_after: Some(12), body: Vec::new() });
        assert_eq!(judge(busy, today).unwrap_err(), Failure::Status { code: 429, retry_after: Some(12) });
        assert_eq!(judge(Err(http::Transport::HostNotFound), today).unwrap_err(), Failure::Dns);
        assert_eq!(judge(Err(http::Transport::Timeout), today).unwrap_err(), Failure::Timeout);
    }
}
