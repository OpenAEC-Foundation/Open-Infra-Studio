//! OpenStreetMap via the Overpass API — worldwide buildings, roads, rail,
//! water, civil structures, land use, utilities, fences and house numbers.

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
/// case. A rate limit set through the main name may sit on either of them,
/// and one set by either of them also holds for the main name (see
/// [`may_share_backend`]). Then VK Maps (worldwide, current data, no stated
/// limits).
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
/// No request starts later than this after the first one.
const DEADLINE_S: u64 = 480;
/// Data older than this means the server's replication has stopped.
const STALE_DAYS: i64 = 7;
// The client outwaits the server's own limit, and a first round in which
// every server times out still ends before the deadline.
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
    /// Seconds the server wants us to stay away after its `tries`-th failure,
    /// however long, or `None` when another try there is pointless: a timeout
    /// or a server error would recur, a missing host or stale data stays so.
    /// Overload is retried with exponential backoff, as the main instance asks;
    /// after a 429 the OSM wiki asks for at least 30 s. A `Retry-After` can
    /// lengthen that wait but never shorten it.
    fn wait(&self, tries: usize) -> Option<u64> {
        let base: u64 = match self {
            Failure::Status { code: 429, .. } => 30,
            Failure::Status { code: 502..=504, .. } | Failure::Connect(_) => 10,
            _ => return None,
        };
        let asked = match self {
            Failure::Status { retry_after: Some(s), .. } => *s,
            _ => 0,
        };
        Some((base << (tries.max(1) - 1)).max(asked))
    }

    /// [`Failure::wait`], or `None` when that is longer than [`MAX_WAIT_S`].
    fn backoff(&self, tries: usize) -> Option<u64> {
        self.wait(tries).filter(|s| *s <= MAX_WAIT_S)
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

/// Whether two server URLs can end up on the same machine: the same host, or
/// a name and a name under it (`overpass-api.de` is round robin over
/// `z.overpass-api.de` and `lz4.overpass-api.de`). A rate limit is per client
/// and per machine, so it holds for every such name.
fn may_share_backend(a: &str, b: &str) -> bool {
    let (a, b) = (host(a), host(b));
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// The attempts so far, per server, with the second (counted from the first
/// request) each one failed.
struct Attempts<'a> {
    servers: &'a [&'a str],
    failed: Vec<Vec<(Failure, u64)>>,
}

impl<'a> Attempts<'a> {
    fn new(servers: &'a [&'a str]) -> Self {
        Attempts { servers, failed: vec![Vec::new(); servers.len()] }
    }

    /// The second until which a 429 on another name for the same machine
    /// keeps us away from server `i`.
    fn rate_limited_until(&self, i: usize) -> u64 {
        (0..self.servers.len())
            .filter(|&j| j != i && may_share_backend(self.servers[i], self.servers[j]))
            .flat_map(|j| self.failed[j].iter().enumerate())
            .filter(|(_, (f, _))| matches!(f, Failure::Status { code: 429, .. }))
            .map(|(k, (f, at))| at + f.wait(k + 1).unwrap_or(0))
            .max()
            .unwrap_or(0)
    }

    /// The next server to try and how long to wait first, given the second
    /// `now`: every server once, in order, then whichever retryable server is
    /// ready first, until each has had [`MAX_TRIES`]. No server is ready while
    /// another name for its machine is rate limited, and nothing starts after
    /// [`DEADLINE_S`]: call this again after waiting, right before sending.
    fn next(&self, now: u64) -> Option<(usize, u64)> {
        if now > DEADLINE_S {
            return None;
        }
        self.failed
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let own = match f.last() {
                    None => 0,
                    Some(_) if f.len() >= MAX_TRIES => return None,
                    Some((last, at)) => at + last.backoff(f.len())?,
                };
                Some((own.max(self.rate_limited_until(i)), i))
            })
            .filter(|(ready, _)| *ready <= DEADLINE_S)
            .min()
            .map(|(ready, i)| (i, ready.saturating_sub(now)))
    }

    fn record(&mut self, server: usize, failure: Failure, at: u64) {
        self.failed[server].push((failure, at));
    }

    /// Every server and what went wrong there, for the final error.
    fn report(&self, lang: Lang) -> String {
        let per_server: Vec<String> = self
            .servers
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

/// Days since 1970-01-01 of an ISO date (`2026-11-30T21:36:21Z`).
fn epoch_days(stamp: &str) -> Option<i64> {
    let mut it = stamp.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Judge one server's answer: the JSON, or why it is not usable.
fn judge(answer: Result<http::Answer, http::Transport>, today: i64) -> Result<Value, Failure> {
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
    let stamp = json["osm3s"]["timestamp_osm_base"].as_str().unwrap_or("");
    if epoch_days(stamp).is_some_and(|d| today - d > STALE_DAYS) {
        return Err(Failure::Stale(stamp[..10].to_string()));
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

/// One combined Overpass query for all chosen themes (kinder to the public
/// servers); the result is sorted per theme on the client.
pub fn fetch(site: &Site, themes: &[&Theme], progress: &dyn Fn(String)) -> Result<Vec<Vec<Feature>>, String> {
    let [w, s, e, n] = site.bbox_lonlat()?;
    let bbox = format!("{s:.7},{w:.7},{n:.7},{e:.7}");
    let statements: String = themes.iter().map(|t| t.query.replace("{bbox}", &bbox)).collect();
    let query = format!("[out:json][timeout:{QUERY_TIMEOUT_S}];({statements});out geom;");
    let lang = crate::lang::current();
    let today = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0) as i64;
    let start = std::time::Instant::now();
    let mut attempts = Attempts::new(SERVERS);
    let json = loop {
        let Some((i, wait)) = attempts.next(start.elapsed().as_secs()) else {
            return Err(attempts.report(lang));
        };
        let h = host(SERVERS[i]);
        if wait > 0 {
            progress(match (attempts.failed[i].last(), lang) {
                (Some((f, _)), Lang::Nl) => format!("{h}: {}; opnieuw over {wait} s…", f.describe(lang)),
                (Some((f, _)), Lang::En) => format!("{h}: {}; retrying in {wait} s…", f.describe(lang)),
                (None, Lang::Nl) => format!("{h}: te veel verzoeken via een andere naam voor deze server; proberen over {wait} s…"),
                (None, Lang::En) => format!("{h}: too many requests via another name for this server; trying in {wait} s…"),
            });
            std::thread::sleep(std::time::Duration::from_secs(wait));
            // Choose again: time has passed, and the deadline may be too.
            continue;
        }
        progress(match lang {
            Lang::Nl => format!("OpenStreetMap ophalen via {h}… (kan even duren)"),
            Lang::En => format!("Fetching OpenStreetMap via {h}… (may take a while)"),
        });
        match judge(http::post_form(SERVERS[i], &[("data", &query)], ATTEMPT_TIMEOUT_S), today) {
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

    /// Servers on separate machines.
    static INDEPENDENT: [&str; 4] = ["https://a.example/api/interpreter", "https://b.example/api/interpreter", "https://c.example/api/interpreter", "https://d.example/api/interpreter"];

    fn independent(n: usize) -> Attempts<'static> {
        Attempts::new(&INDEPENDENT[..n])
    }

    #[test]
    fn every_server_once_in_order_first() {
        let mut a = independent(4);
        for i in 0..4 {
            assert_eq!(a.next(i as u64), Some((i, 0)));
            a.record(i, Failure::Dns, i as u64);
        }
        // Nothing worth retrying: a missing host stays missing.
        assert_eq!(a.next(4), None);
    }

    #[test]
    fn overload_backs_off_exponentially_and_stops_after_max_tries() {
        let mut a = independent(2);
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
        let mut a = independent(1);
        a.record(0, status(429), 0);
        assert_eq!(a.next(1), Some((0, 29)));
        a.record(0, status(429), 30);
        assert_eq!(a.next(30), Some((0, 60)));
    }

    #[test]
    fn a_short_retry_after_does_not_shorten_the_backoff() {
        let mut a = independent(1);
        a.record(0, Failure::Status { code: 429, retry_after: Some(12) }, 0);
        assert_eq!(a.next(1), Some((0, 29)));
        a.record(0, Failure::Status { code: 429, retry_after: Some(12) }, 30);
        assert_eq!(a.next(31), Some((0, 59)));
        let mut b = independent(1);
        b.record(0, Failure::Status { code: 503, retry_after: Some(5) }, 0);
        assert_eq!(b.next(0), Some((0, 10)));
    }

    #[test]
    fn a_rate_limit_holds_for_every_name_of_the_same_machine() {
        assert!(may_share_backend(SERVERS[0], SERVERS[1]) && may_share_backend(SERVERS[2], SERVERS[0]));
        assert!(!may_share_backend(SERVERS[1], SERVERS[2]) && !may_share_backend(SERVERS[0], SERVERS[3]));
        // The main name answers 429: either direct name may be the machine
        // that did, so both wait with it and the mirror goes first.
        let mut a = Attempts::new(SERVERS);
        a.record(0, Failure::Status { code: 429, retry_after: Some(60) }, 1);
        assert_eq!(a.next(1), Some((3, 0)));
        a.record(3, Failure::Dns, 2);
        // Ready at 61, all three; the main name goes first.
        assert_eq!(a.next(2), Some((0, 59)));
        // A direct name answers 429: the main name may lead there and waits
        // too; the other direct name is a different machine.
        let mut b = Attempts::new(SERVERS);
        b.record(0, status(502), 0); // ready at 10 on its own
        b.record(1, status(429), 1); // keeps 0 and 1 away until 31
        b.record(2, status(502), 2); // ready at 12
        b.record(3, status(502), 3); // ready at 13
        assert_eq!(b.next(3), Some((2, 9)));
        b.record(2, Failure::Timeout, 127);
        b.record(3, Failure::Timeout, 242);
        assert_eq!(b.next(242), Some((0, 0)));
    }

    #[test]
    fn retry_after_is_honoured_up_to_a_limit() {
        let mut a = independent(2);
        a.record(0, Failure::Status { code: 503, retry_after: Some(45) }, 0);
        a.record(1, Failure::Status { code: 429, retry_after: Some(600) }, 0);
        assert_eq!(a.next(0), Some((0, 45)));
        a.record(0, Failure::Status { code: 503, retry_after: Some(600) }, 45);
        assert_eq!(a.next(45), None);
    }

    #[test]
    fn earliest_ready_server_goes_first() {
        let mut a = independent(3);
        a.record(0, status(429), 0); // ready at 30
        a.record(1, status(502), 2); // ready at 12
        a.record(2, Failure::Connect("reset".into()), 3); // ready at 13
        assert_eq!(a.next(5), Some((1, 7)));
    }

    #[test]
    fn no_retry_starts_after_the_deadline() {
        let mut a = independent(1);
        a.record(0, status(502), DEADLINE_S - 5);
        assert_eq!(a.next(DEADLINE_S - 5), None);
    }

    #[test]
    fn a_retry_delayed_past_the_deadline_by_another_request_is_dropped() {
        let mut a = independent(2);
        a.record(1, status(502), DEADLINE_S - 80); // ready at DEADLINE_S - 70
        a.record(0, status(502), DEADLINE_S - 25); // ready 15 s before the deadline
        assert_eq!(a.next(DEADLINE_S - 25), Some((1, 0)));
        // That retry of server 1 runs until 80 s past the deadline; server 0
        // has been eligible all that time, but it is too late now.
        a.record(1, Failure::Timeout, DEADLINE_S + 80);
        assert_eq!(a.next(DEADLINE_S), Some((0, 0)));
        assert_eq!(a.next(DEADLINE_S + 1), None);
        assert_eq!(a.next(DEADLINE_S + 80), None);
    }

    #[test]
    fn report_names_every_server_and_reason_in_both_languages() {
        let servers = ["https://a.example/api/interpreter", "https://b.example/api/interpreter", "https://c.example/x/api/interpreter", "https://d.example/api/interpreter"];
        let mut a = Attempts::new(&servers);
        a.record(0, status(502), 0);
        a.record(0, Failure::Status { code: 429, retry_after: Some(40) }, 10);
        a.record(1, Failure::Timeout, 125);
        a.record(2, Failure::Dns, 125);
        a.record(3, Failure::Stale("2026-05-31".into()), 130);
        assert_eq!(
            a.report(Lang::Nl),
            format!(
                "OpenStreetMap (Overpass): geen enkele server gaf bruikbare gegevens — probeer het later opnieuw. \
                 a.example: HTTP 502 (server vol), HTTP 429 (te veel verzoeken), opnieuw proberen na 40 s; \
                 b.example: geen antwoord binnen {ATTEMPT_TIMEOUT_S} s; c.example: servernaam onbekend (DNS); \
                 d.example: verouderde gegevens (stand 2026-05-31)."
            )
        );
        assert_eq!(
            a.report(Lang::En),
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
        let today = epoch_days("2026-11-30").unwrap();
        assert_eq!(today, 20_787);
        assert_eq!(epoch_days("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch_days("2000-03-01"), Some(11_017));
        let fresh = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[]}"#;
        assert!(judge(ok(fresh), today).is_ok());
        let stale = r#"{"osm3s":{"timestamp_osm_base":"2026-05-31T22:37:44Z"},"elements":[]}"#;
        assert_eq!(judge(ok(stale), today).unwrap_err(), Failure::Stale("2026-05-31".into()));
        let remark = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[],"remark":"runtime error: Query timed out in \"query\" at line 1 after 91 seconds."}"#;
        assert!(matches!(judge(ok(remark), today), Err(Failure::Remark(r)) if r.contains("timed out")));
        assert_eq!(judge(ok("<html>"), today).unwrap_err(), Failure::Invalid);
        let busy = Ok(http::Answer { status: 429, retry_after: Some(12), body: Vec::new() });
        assert_eq!(judge(busy, today).unwrap_err(), Failure::Status { code: 429, retry_after: Some(12) });
        assert_eq!(judge(Err(http::Transport::HostNotFound), today).unwrap_err(), Failure::Dns);
        assert_eq!(judge(Err(http::Transport::Timeout), today).unwrap_err(), Failure::Timeout);
    }
}
