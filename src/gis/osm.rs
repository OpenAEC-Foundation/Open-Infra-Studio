use std::time::{Duration, Instant};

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
    pub aci: i16,
    pub query: &'static str,
    pub label_tag: Option<&'static str>,
    pub default_on: bool,
    pub nlcs: Option<(&'static str, &'static str)>,
    matcher: fn(&serde_json::Map<String, Value>, &str) -> bool,
}

impl Theme {
    pub fn matches(&self, tags: &serde_json::Map<String, Value>, kind: &str) -> bool {
        (self.matcher)(tags, kind)
    }
}

pub fn theme_of(layer: &str, data: &std::collections::BTreeMap<String, String>) -> Option<&'static Theme> {
    THEMES.iter().find(|t| t.layer.eq_ignore_ascii_case(layer)).or_else(|| {
        let from_osm = ["osm_id", "osm_way_id", "osm_type"].iter().any(|k| data.contains_key(*k));
        let tags = from_osm.then(|| data.iter().map(|(k, v)| (k.clone(), Value::from(v.as_str()))).collect())?;
        THEMES.iter().find(|t| t.matches(&tags, ""))
    })
}

fn tag<'a>(t: &'a serde_json::Map<String, Value>, k: &str) -> &'a str {
    t.get(k).and_then(Value::as_str).unwrap_or("")
}

pub const THEMES: &[Theme] = &[
    Theme { id: "gebouwen", label: "Gebouwen", label_en: "Buildings", layer: "OSM-GEBOUWEN", aci: 30, default_on: true, label_tag: None, nlcs: Some(("OG", "BEBOUWING")),
        query: r#"way["building"]({bbox});relation["building"]({bbox});"#,
        matcher: |t, _| !tag(t, "building").is_empty() },
    Theme { id: "wegen", label: "Wegen en paden", label_en: "Roads and paths", layer: "OSM-WEGEN", aci: 2, default_on: true, label_tag: Some("name"), nlcs: Some(("OG", "WEG")),
        query: r#"way["highway"]({bbox});"#,
        matcher: |t, _| !tag(t, "highway").is_empty() },
    Theme { id: "spoor", label: "Spoor, tram en metro", label_en: "Rail, tram and metro", layer: "OSM-SPOOR", aci: 6, default_on: true, label_tag: None, nlcs: Some(("AM", "AS_SPOOR")),
        query: r#"way["railway"~"^(rail|tram|light_rail|subway|narrow_gauge|monorail)$"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "railway"), "rail" | "tram" | "light_rail" | "subway" | "narrow_gauge" | "monorail") },
    Theme { id: "water", label: "Water en waterlopen", label_en: "Water and waterways", layer: "OSM-WATER", aci: 5, default_on: true, label_tag: Some("name"), nlcs: Some(("OG", "WATER")),
        query: r#"way["waterway"]({bbox});way["natural"="water"]({bbox});relation["natural"="water"]({bbox});"#,
        matcher: |t, _| !tag(t, "waterway").is_empty() || tag(t, "natural") == "water" },
    Theme { id: "kunstwerken", label: "Kunstwerken (bruggen, tunnels, viaducten)", label_en: "Structures (bridges, tunnels, viaducts)", layer: "OSM-KUNSTWERKEN", aci: 1, default_on: false, label_tag: Some("name"), nlcs: Some(("KW", "KUNSTWERK")),
        query: r#"way["man_made"="bridge"]({bbox});way["bridge"]["bridge"!="no"]({bbox});way["tunnel"]["tunnel"!="no"]({bbox});"#,
        matcher: |t, _| tag(t, "man_made") == "bridge" || !matches!(tag(t, "bridge"), "" | "no") || !matches!(tag(t, "tunnel"), "" | "no") },
    Theme { id: "landgebruik", label: "Landgebruik", label_en: "Land use", layer: "OSM-LANDGEBRUIK", aci: 3, default_on: false, label_tag: None, nlcs: None,
        query: r#"way["landuse"]({bbox});relation["landuse"]({bbox});"#,
        matcher: |t, _| !tag(t, "landuse").is_empty() },
    Theme { id: "leidingen", label: "Kabels en leidingen (hoogspanning, pijpleidingen)", label_en: "Cables and utilities (power lines, pipelines)", layer: "OSM-KABELS-LEIDINGEN", aci: 9, default_on: false, label_tag: None, nlcs: None,
        query: r#"way["power"~"^(line|minor_line|cable)$"]({bbox});way["man_made"="pipeline"]({bbox});node["power"="tower"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "power"), "line" | "minor_line" | "cable" | "tower") || tag(t, "man_made") == "pipeline" },
    Theme { id: "grenzen", label: "Terreingrenzen, hekken en keerwanden", label_en: "Boundaries, fences and retaining walls", layer: "OSM-GRENZEN", aci: 4, default_on: false, label_tag: None, nlcs: None,
        query: r#"way["barrier"~"^(fence|wall|hedge|retaining_wall|guard_rail)$"]({bbox});"#,
        matcher: |t, _| matches!(tag(t, "barrier"), "fence" | "wall" | "hedge" | "retaining_wall" | "guard_rail") },
    Theme { id: "huisnummers", label: "Huisnummers", label_en: "House numbers", layer: "OSM-ADRESSEN", aci: 8, default_on: false, label_tag: Some("addr:housenumber"), nlcs: Some(("OG", "BEBOUWING_HUISNUMMER")),
        query: r#"node["addr:housenumber"]({bbox});"#,
        matcher: |t, kind| kind == "node" && !tag(t, "addr:housenumber").is_empty() },
];

const SERVERS: &[&str] = &[
    "https://overpass-api.de/api/interpreter",
    "https://z.overpass-api.de/api/interpreter",
    "https://lz4.overpass-api.de/api/interpreter",
    "https://maps.mail.ru/osm/tools/overpass/api/interpreter",
];

const QUERY_TIMEOUT_S: u64 = 90;
const ATTEMPT_TIMEOUT_S: u64 = QUERY_TIMEOUT_S + 25;
const MAX_TRIES: usize = 3;
const MAX_WAIT_S: u64 = 120;
const DEADLINE_S: u64 = 480;
const DEADLINE: Duration = Duration::from_secs(DEADLINE_S);
const STALE_DAYS: i64 = 7;
const _: () = assert!(ATTEMPT_TIMEOUT_S > QUERY_TIMEOUT_S && SERVERS.len() as u64 * ATTEMPT_TIMEOUT_S <= DEADLINE_S);

#[derive(Clone, Debug, PartialEq)]
enum Failure {
    Status { code: u16, retry_after: Option<u64> },
    Timeout,
    Dns,
    Connect(String),
    Stale(String),
    Remark(String),
    Invalid,
}

impl Failure {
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

    fn shared_wait(&self, tries: usize) -> Option<u64> {
        match self {
            Failure::Status { code: 429, .. } => self.wait(tries),
            Failure::Status { code: 503, retry_after: Some(s) } => Some(*s),
            _ => None,
        }
    }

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

fn may_share_backend(a: &str, b: &str) -> bool {
    let (a, b) = (host(a), host(b));
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

struct Attempts<'a> {
    servers: &'a [&'a str],
    failed: Vec<Vec<(Failure, Duration)>>,
}

impl<'a> Attempts<'a> {
    fn new(servers: &'a [&'a str]) -> Self {
        Attempts { servers, failed: vec![Vec::new(); servers.len()] }
    }

    fn paused_until(&self, i: usize) -> Duration {
        (0..self.servers.len())
            .filter(|&j| j != i && may_share_backend(self.servers[i], self.servers[j]))
            .flat_map(|j| self.failed[j].iter().enumerate())
            .filter_map(|(k, (f, at))| Some(at.saturating_add(Duration::from_secs(f.shared_wait(k + 1)?))))
            .max()
            .unwrap_or(Duration::ZERO)
    }

    fn next(&self, now: Duration) -> Option<(usize, Duration)> {
        if now > DEADLINE {
            return None;
        }
        self.failed
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let own = match f.last() {
                    None => Duration::ZERO,
                    Some(_) if f.len() >= MAX_TRIES => return None,
                    Some((last, at)) => at.saturating_add(Duration::from_secs(last.backoff(f.len())?)),
                };
                Some((own.max(self.paused_until(i)), i))
            })
            .filter(|(ready, _)| *ready <= DEADLINE && ready.saturating_sub(now) <= Duration::from_secs(MAX_WAIT_S))
            .min_by_key(|&(ready, i)| (ready.max(now), !self.failed[i].is_empty(), i))
            .map(|(ready, i)| (i, ready.saturating_sub(now)))
    }

    fn record(&mut self, server: usize, failure: Failure, at: Duration) {
        self.failed[server].push((failure, at));
    }

    fn report(&self, now: Duration, lang: Lang) -> String {
        let per_server: Vec<String> = self
            .servers
            .iter()
            .zip(&self.failed)
            .enumerate()
            .map(|(i, (url, f))| {
                let reasons: Vec<String> = if f.is_empty() {
                    let limited = self.paused_until(i) > now;
                    vec![match (limited, lang) {
                        (true, Lang::Nl) => "niet geprobeerd: deze server vroeg via een andere naam om een pauze".into(),
                        (true, Lang::En) => "not tried: this server asked for a pause via another name".into(),
                        (false, Lang::Nl) => format!("niet geprobeerd: tijdslimiet van {DEADLINE_S} s bereikt"),
                        (false, Lang::En) => format!("not tried: time limit of {DEADLINE_S} s reached"),
                    }]
                } else {
                    f.iter().map(|(x, _)| x.describe(lang)).collect()
                };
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

fn judge(answer: Result<http::Answer, http::Transport>, now: chrono::DateTime<chrono::Utc>) -> Result<Vec<Value>, Failure> {
    let a = answer.map_err(|t| match t {
        http::Transport::Timeout => Failure::Timeout,
        http::Transport::HostNotFound => Failure::Dns,
        http::Transport::Other(e) => Failure::Connect(e),
    })?;
    if !(200..300).contains(&a.status) {
        return Err(Failure::Status { code: a.status, retry_after: a.retry_after });
    }
    let mut json: Value = serde_json::from_slice(&a.body).map_err(|_| Failure::Invalid)?;
    if let Some(remark) = json["remark"].as_str().filter(|r| r.contains("error") || r.contains("timed out")) {
        return Err(Failure::Remark(remark.trim().to_string()));
    }
    let stamp = json["osm3s"]["timestamp_osm_base"].as_str().unwrap_or("");
    if chrono::DateTime::parse_from_rfc3339(stamp).is_ok_and(|at| now - at.with_timezone(&chrono::Utc) > chrono::TimeDelta::days(STALE_DAYS)) {
        return Err(Failure::Stale(stamp.get(..10).unwrap_or(stamp).to_string()));
    }
    match json.get_mut("elements").map(Value::take) {
        Some(Value::Array(elements)) => Ok(elements),
        _ => Err(Failure::Invalid),
    }
}

fn coords(geom: &Value) -> Vec<[f64; 2]> {
    geom.as_array()
        .map(|a| a.iter().filter_map(|g| Some([g["lon"].as_f64()?, g["lat"].as_f64()?])).collect())
        .unwrap_or_default()
}

fn is_ring(c: &[[f64; 2]]) -> bool {
    c.len() > 3 && c.first() == c.last()
}

type Lines = Vec<Vec<[f64; 2]>>;

fn joined_into_rings(ways: Lines) -> (Lines, Lines) {
    let (mut rings, mut loose): (Lines, Lines) = ways.into_iter().partition(|way| is_ring(way));
    let mut unclosed = Vec::new();
    while !loose.is_empty() {
        let mut line = loose.remove(0);
        while let (false, Some(end)) = (is_ring(&line), line.last().copied()) {
            let Some(next) = loose.iter().position(|way| way.first() == Some(&end) || way.last() == Some(&end)) else { break };
            let mut way = loose.remove(next);
            if way.first() != Some(&end) {
                way.reverse();
            }
            line.extend(way.into_iter().skip(1));
        }
        if is_ring(&line) { rings.push(line) } else { unclosed.push(line) }
    }
    (rings, unclosed)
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
            let closed = is_ring(&c);
            f.lines.push((c, closed));
        }
        "relation" => {
            let members = |inner: bool| {
                el["members"].as_array().into_iter().flatten()
                    .filter(move |m| (m["role"] == "inner") == inner)
                    .map(|m| coords(&m["geometry"]))
                    .filter(|c| c.len() > 1)
                    .collect::<Vec<_>>()
            };
            let (outlines, mut unclosed) = joined_into_rings(members(false));
            let (holes, inner_unclosed) = joined_into_rings(members(true));
            unclosed.extend(f.push_areas(outlines, holes));
            f.lines.extend(unclosed.into_iter().chain(inner_unclosed).map(|line| (line, false)));
            if f.lines.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(f)
}

pub struct Fetched {
    pub per_theme: Vec<Vec<Feature>>,
    pub from_tiles: bool,
    pub from_overpass: Option<&'static str>,
}

impl Fetched {
    pub fn servers(&self) -> String {
        self.from_tiles.then_some("OpenFreeMap").into_iter().chain(self.from_overpass).collect::<Vec<_>>().join(crate::lang::tr(" en ", " and "))
    }

    pub fn attribution(&self, lang: Lang) -> String {
        let osm = match lang {
            Lang::Nl => "© OpenStreetMap-bijdragers, ODbL",
            Lang::En => "© OpenStreetMap contributors, ODbL",
        };
        if self.from_tiles { format!("{}; {osm}", super::openfreemap::ATTRIBUTION) } else { osm.to_string() }
    }
}

pub fn fetch(site: &Site, themes: &[&Theme], whole: bool, progress: &dyn Fn(String)) -> Result<Fetched, String> {
    let lang = crate::lang::current();
    let runs_over_the_line = super::globe::halves(site.bbox_lonlat()?).len() > 1;
    let mut out = Fetched { per_theme: themes.iter().map(|_| Vec::new()).collect(), from_tiles: false, from_overpass: None };
    let (tiled, mut rest): (Vec<usize>, Vec<usize>) = (0..themes.len()).partition(|&i| !runs_over_the_line && super::openfreemap::covers(themes[i].id));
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
        let (per, server) = fetch_overpass(site, &sub, progress).map_err(|e| match &tiles_error {
            Some(t) => format!("{e} (OpenFreeMap: {t})"),
            None => e,
        })?;
        for (i, f) in rest.iter().zip(per) {
            out.per_theme[*i] = f;
        }
        out.from_overpass = Some(server);
    }
    for features in &mut out.per_theme {
        super::vector::keep_reaching_the_area(&super::crs::Placement::current(), site, "EPSG:4326", features)?;
    }
    Ok(out)
}

fn fetch_overpass(site: &Site, themes: &[&Theme], progress: &dyn Fn(String)) -> Result<(Vec<Vec<Feature>>, &'static str), String> {
    let boxes = super::globe::halves(site.bbox_lonlat()?).into_iter().map(|[w, s, e, n]| format!("{s:.7},{w:.7},{n:.7},{e:.7}"));
    let statements: String = boxes.flat_map(|bbox| themes.iter().map(move |t| t.query.replace("{bbox}", &bbox))).collect();
    let query = format!("[out:json][timeout:{QUERY_TIMEOUT_S}];({statements});out geom;");
    let lang = crate::lang::current();
    let start = Instant::now();
    let mut attempts = Attempts::new(SERVERS);
    let (elements, server) = loop {
        let Some((i, wait)) = attempts.next(start.elapsed()) else {
            return Err(attempts.report(start.elapsed(), lang));
        };
        let h = host(SERVERS[i]);
        if !wait.is_zero() {
            let wait_s = wait.as_secs_f64().ceil() as u64;
            progress(match (attempts.failed[i].last(), lang) {
                (Some((f, _)), Lang::Nl) => format!("{h}: {}; opnieuw over {wait_s} s…", f.describe(lang)),
                (Some((f, _)), Lang::En) => format!("{h}: {}; retrying in {wait_s} s…", f.describe(lang)),
                (None, Lang::Nl) => format!("{h}: deze server vroeg via een andere naam om een pauze; proberen over {wait_s} s…"),
                (None, Lang::En) => format!("{h}: this server asked for a pause via another name; trying in {wait_s} s…"),
            });
            std::thread::sleep(wait);
            continue;
        }
        progress(match lang {
            Lang::Nl => format!("OpenStreetMap ophalen via {h}… (kan even duren)"),
            Lang::En => format!("Fetching OpenStreetMap via {h}… (may take a while)"),
        });
        if start.elapsed() > DEADLINE {
            continue;
        }
        match judge(http::post_form(SERVERS[i], &[("data", &query)], ATTEMPT_TIMEOUT_S), chrono::Utc::now()) {
            Ok(elements) => break (elements, h),
            Err(f) => attempts.record(i, f, start.elapsed()),
        }
    };
    let mut out: Vec<Vec<Feature>> = themes.iter().map(|_| Vec::new()).collect();
    for el in elements {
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
    Ok((out, server))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> Failure {
        Failure::Status { code, retry_after: None }
    }

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    static INDEPENDENT: [&str; 4] = ["https://a.example/api/interpreter", "https://b.example/api/interpreter", "https://c.example/api/interpreter", "https://d.example/api/interpreter"];

    fn independent(n: usize) -> Attempts<'static> {
        Attempts::new(&INDEPENDENT[..n])
    }

    #[test]
    fn every_server_once_in_order_first() {
        let mut a = independent(4);
        for i in 0..4 {
            assert_eq!(a.next(s(i as u64)), Some((i, s(0))));
            a.record(i, Failure::Dns, s(i as u64));
        }
        assert_eq!(a.next(s(4)), None);
    }

    #[test]
    fn overload_backs_off_exponentially_and_stops_after_max_tries() {
        let mut a = independent(2);
        a.record(0, status(502), s(0));
        a.record(1, Failure::Timeout, s(115));
        assert_eq!(a.next(s(115)), Some((0, s(0))));
        a.record(0, status(504), s(116));
        assert_eq!(a.next(s(116)), Some((0, s(20))));
        a.record(0, status(502), s(136));
        assert_eq!(a.failed[0].len(), MAX_TRIES);
        assert_eq!(a.next(s(136)), None);
    }

    #[test]
    fn too_many_requests_waits_at_least_thirty_seconds() {
        let mut a = independent(1);
        a.record(0, status(429), s(0));
        assert_eq!(a.next(s(1)), Some((0, s(29))));
        a.record(0, status(429), s(30));
        assert_eq!(a.next(s(30)), Some((0, s(60))));
    }

    #[test]
    fn a_short_retry_after_does_not_shorten_the_backoff() {
        let mut a = independent(1);
        a.record(0, Failure::Status { code: 429, retry_after: Some(12) }, s(0));
        assert_eq!(a.next(s(1)), Some((0, s(29))));
        a.record(0, Failure::Status { code: 429, retry_after: Some(12) }, s(30));
        assert_eq!(a.next(s(31)), Some((0, s(59))));
        let mut b = independent(1);
        b.record(0, Failure::Status { code: 503, retry_after: Some(5) }, s(0));
        assert_eq!(b.next(s(0)), Some((0, s(10))));
    }

    #[test]
    fn a_rate_limit_holds_for_every_name_of_the_same_machine() {
        assert!(may_share_backend(SERVERS[0], SERVERS[1]) && may_share_backend(SERVERS[2], SERVERS[0]));
        assert!(!may_share_backend(SERVERS[1], SERVERS[2]) && !may_share_backend(SERVERS[0], SERVERS[3]));
        let mut a = Attempts::new(SERVERS);
        a.record(0, Failure::Status { code: 429, retry_after: Some(60) }, s(1));
        assert_eq!(a.next(s(1)), Some((3, s(0))));
        a.record(3, Failure::Dns, s(2));
        assert_eq!(a.next(s(2)), Some((1, s(59))));
        a.record(1, Failure::Status { code: 429, retry_after: Some(600) }, s(62));
        assert_eq!(a.next(s(62)), Some((2, s(0))));
        let mut b = Attempts::new(SERVERS);
        b.record(0, status(502), s(0));
        b.record(1, status(429), s(1));
        b.record(2, status(502), s(2));
        b.record(3, status(502), s(3));
        assert_eq!(b.next(s(3)), Some((2, s(9))));
        b.record(2, Failure::Timeout, s(127));
        b.record(3, Failure::Timeout, s(242));
        assert_eq!(b.next(s(242)), Some((0, s(0))));
    }

    #[test]
    fn an_explicit_pause_on_503_holds_for_every_name_of_the_same_machine() {
        let mut a = Attempts::new(SERVERS);
        a.record(0, Failure::Status { code: 503, retry_after: Some(60) }, s(1));
        assert_eq!(a.next(s(1)), Some((3, s(0))));
        a.record(3, Failure::Dns, s(2));
        assert_eq!(a.next(s(2)), Some((1, s(59))));
        let mut b = Attempts::new(SERVERS);
        b.record(1, Failure::Status { code: 503, retry_after: Some(60) }, s(0));
        assert_eq!(b.paused_until(0), s(60));
        assert_eq!(b.paused_until(2), s(0));
        for overload in [status(502), status(503), status(504), Failure::Status { code: 502, retry_after: Some(60) }] {
            let mut c = Attempts::new(SERVERS);
            c.record(0, overload, s(1));
            assert_eq!(c.next(s(1)), Some((1, s(0))));
        }
    }

    #[test]
    fn a_pause_via_another_name_is_waited_for_no_longer_than_the_cap() {
        for limit in [503, 429] {
            let mut a = Attempts::new(SERVERS);
            a.record(0, Failure::Status { code: limit, retry_after: Some(300) }, s(1));
            a.record(3, Failure::Dns, s(2));
            assert_eq!(a.next(s(2)), None, "HTTP {limit}");
            assert!(a.report(s(2), Lang::En).contains("z.overpass-api.de: not tried: this server asked for a pause via another name;"));
        }
        let mut b = Attempts::new(SERVERS);
        b.record(0, Failure::Status { code: 503, retry_after: Some(300) }, s(1));
        b.record(3, status(502), s(2));
        assert_eq!(b.next(s(2)), Some((3, s(10))));
        b.record(3, status(502), s(127));
        assert_eq!(b.next(s(127)), Some((3, s(20))));
        b.record(3, status(502), s(262));
        assert_eq!(b.next(s(262)), Some((1, s(39))));
    }

    #[test]
    fn a_huge_retry_after_keeps_the_other_names_away_without_overflow() {
        let mut a = Attempts::new(SERVERS);
        a.record(0, Failure::Status { code: 429, retry_after: Some(u64::MAX) }, s(1));
        a.record(3, Failure::Dns, s(2));
        assert_eq!(a.next(s(2)), None);
    }

    #[test]
    fn retry_after_is_honoured_up_to_a_limit() {
        let mut a = independent(2);
        a.record(0, Failure::Status { code: 503, retry_after: Some(45) }, s(0));
        a.record(1, Failure::Status { code: 429, retry_after: Some(600) }, s(0));
        assert_eq!(a.next(s(0)), Some((0, s(45))));
        a.record(0, Failure::Status { code: 503, retry_after: Some(600) }, s(45));
        assert_eq!(a.next(s(45)), None);
    }

    #[test]
    fn earliest_ready_server_goes_first() {
        let mut a = independent(3);
        a.record(0, status(429), s(0));
        a.record(1, status(502), s(2));
        a.record(2, Failure::Connect("reset".into()), s(3));
        assert_eq!(a.next(s(5)), Some((1, s(7))));
    }

    #[test]
    fn no_retry_starts_after_the_deadline() {
        let mut a = independent(1);
        a.record(0, status(502), DEADLINE - s(5));
        assert_eq!(a.next(DEADLINE - s(5)), None);
        let mut b = independent(1);
        b.record(0, status(502), DEADLINE - s(30));
        assert_eq!(b.next(DEADLINE), Some((0, s(0))));
        assert_eq!(b.next(DEADLINE + Duration::from_millis(900)), None);
    }

    #[test]
    fn a_retry_delayed_past_the_deadline_by_another_request_is_dropped() {
        let mut a = independent(2);
        a.record(1, status(502), DEADLINE - s(80));
        a.record(0, status(502), DEADLINE - s(25));
        assert_eq!(a.next(DEADLINE - s(25)), Some((1, s(0))));
        a.record(1, Failure::Timeout, DEADLINE + s(80));
        assert_eq!(a.next(DEADLINE), Some((0, s(0))));
        assert_eq!(a.next(DEADLINE + s(1)), None);
        assert_eq!(a.next(DEADLINE + s(80)), None);
    }

    #[test]
    fn report_names_every_server_and_reason_in_both_languages() {
        let servers = ["https://a.example/api/interpreter", "https://b.example/api/interpreter", "https://c.example/x/api/interpreter", "https://d.example/api/interpreter"];
        let mut a = Attempts::new(&servers);
        a.record(0, status(502), s(0));
        a.record(0, Failure::Status { code: 429, retry_after: Some(40) }, s(10));
        a.record(1, Failure::Timeout, s(125));
        a.record(2, Failure::Dns, s(125));
        a.record(3, Failure::Stale("2026-05-31".into()), s(130));
        assert_eq!(
            a.report(s(130), Lang::Nl),
            format!(
                "OpenStreetMap (Overpass): geen enkele server gaf bruikbare gegevens — probeer het later opnieuw. \
                 a.example: HTTP 502 (server vol), HTTP 429 (te veel verzoeken), opnieuw proberen na 40 s; \
                 b.example: geen antwoord binnen {ATTEMPT_TIMEOUT_S} s; c.example: servernaam onbekend (DNS); \
                 d.example: verouderde gegevens (stand 2026-05-31)."
            )
        );
        assert_eq!(
            a.report(s(130), Lang::En),
            format!(
                "OpenStreetMap (Overpass): no server returned usable data — please try again later. \
                 a.example: HTTP 502 (server at capacity), HTTP 429 (too many requests), retry after 40 s; \
                 b.example: no answer within {ATTEMPT_TIMEOUT_S} s; c.example: unknown host name (DNS); \
                 d.example: stale data (as of 2026-05-31)."
            )
        );
    }

    #[test]
    fn report_says_why_a_server_was_not_tried() {
        let mut a = Attempts::new(SERVERS);
        a.record(0, Failure::Status { code: 429, retry_after: Some(600) }, s(1));
        a.record(3, Failure::Dns, s(2));
        assert_eq!(a.next(s(2)), None);
        assert_eq!(
            a.report(s(2), Lang::En),
            "OpenStreetMap (Overpass): no server returned usable data — please try again later. \
             overpass-api.de: HTTP 429 (too many requests), retry after 600 s; \
             z.overpass-api.de: not tried: this server asked for a pause via another name; \
             lz4.overpass-api.de: not tried: this server asked for a pause via another name; \
             maps.mail.ru: unknown host name (DNS)."
        );
        assert!(a.report(s(2), Lang::Nl).contains("z.overpass-api.de: niet geprobeerd: deze server vroeg via een andere naam om een pauze;"));
        let mut b = independent(2);
        b.record(0, Failure::Timeout, DEADLINE + s(1));
        assert_eq!(b.next(DEADLINE + s(1)), None);
        assert!(b.report(DEADLINE + s(1), Lang::Nl).ends_with(&format!("b.example: niet geprobeerd: tijdslimiet van {DEADLINE_S} s bereikt.")));
        assert!(b.report(DEADLINE + s(1), Lang::En).ends_with(&format!("b.example: not tried: time limit of {DEADLINE_S} s reached.")));
    }

    fn ok(body: &str) -> Result<http::Answer, http::Transport> {
        Ok(http::Answer { status: 200, retry_after: None, body: body.as_bytes().to_vec() })
    }

    #[test]
    fn answers_are_judged() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-30T23:59:00Z").unwrap().with_timezone(&chrono::Utc);
        let fresh = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[]}"#;
        assert_eq!(judge(ok(fresh), now), Ok(Vec::new()));
        let one = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[{"type":"node","id":1,"lat":52.0,"lon":4.0,"tags":{"addr:housenumber":"12"}}]}"#;
        let elements = judge(ok(one), now).unwrap();
        assert_eq!(elements.len(), 1);
        let f = to_feature(&elements[0]).unwrap();
        assert_eq!(f.points, vec![[4.0, 52.0]]);
        let stale = r#"{"osm3s":{"timestamp_osm_base":"2026-11-23T00:00:00Z"},"elements":[]}"#;
        assert_eq!(judge(ok(stale), now).unwrap_err(), Failure::Stale("2026-11-23".into()));
        let week = r#"{"osm3s":{"timestamp_osm_base":"2026-11-24T00:00:00Z"},"elements":[]}"#;
        assert!(judge(ok(week), now).is_ok());
        let remark = r#"{"osm3s":{"timestamp_osm_base":"2026-11-30T21:36:21Z"},"elements":[],"remark":"runtime error: Query timed out in \"query\" at line 1 after 91 seconds."}"#;
        assert!(matches!(judge(ok(remark), now), Err(Failure::Remark(r)) if r.contains("timed out")));
        assert_eq!(judge(ok("<html>"), now).unwrap_err(), Failure::Invalid);
        assert_eq!(judge(ok(r#"{"message":"service unavailable"}"#), now).unwrap_err(), Failure::Invalid);
        assert_eq!(judge(ok("{}"), now).unwrap_err(), Failure::Invalid);
        assert!(judge(ok(r#"{"osm3s":{"timestamp_osm_base":"2026-11-31T00:00:00Z"},"elements":[]}"#), now).is_ok());
        let busy = Ok(http::Answer { status: 429, retry_after: Some(12), body: Vec::new() });
        assert_eq!(judge(busy, now).unwrap_err(), Failure::Status { code: 429, retry_after: Some(12) });
        assert_eq!(judge(Err(http::Transport::HostNotFound), now).unwrap_err(), Failure::Dns);
        assert_eq!(judge(Err(http::Transport::Timeout), now).unwrap_err(), Failure::Timeout);
    }
}
