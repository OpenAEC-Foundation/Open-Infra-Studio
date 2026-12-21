use std::sync::OnceLock;
use std::time::Duration;

use ureq::Agent;

const USER_AGENT: &str = concat!(
    "OpenInfra/",
    env!("CARGO_PKG_VERSION"),
    " (Open CAD Studio plugin)"
);
const MAX_BODY: u64 = 256 * 1024 * 1024;
pub(super) const DOWNLOAD_IDLE_LIMIT: Duration = Duration::from_secs(30);

fn agent(timeout_s: u64) -> Agent {
    Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_s)))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .build()
        .into()
}

fn default_agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| agent(120))
}

pub struct Fetched {
    pub content_type: String,
    pub content_crs: Option<String>,
    pub body: Vec<u8>,
    pub url: String,
}

fn host_of(url: &str) -> &str {
    url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url)
}

fn finish(url: &str, resp: Result<ureq::http::Response<ureq::Body>, String>) -> Result<Fetched, String> {
    use ureq::ResponseExt;
    let mut resp = resp?;
    let reached = resp.get_uri().to_string();
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let content_crs = resp.headers().get("content-crs").and_then(|v| v.to_str().ok()).map(|v| v.trim().trim_matches(['<', '>']).to_string());
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()
        .map_err(|e| format!("{}: {e}", host_of(url)))?;
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&body);
        let detail = service_error(&text).unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("HTTP {status} van {} — {}", host_of(url), detail.trim()));
    }
    Ok(Fetched { content_type, content_crs, body, url: reached })
}

pub struct Downloaded {
    pub unchanged: bool,
    pub from: String,
    pub size: u64,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub content_type: String,
}

fn download_agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            .timeout_recv_body(Some(Duration::from_secs(3600)))
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            .build()
            .into()
    })
}

pub fn download_to(url: &str, headers: &[(&str, &str)], credential: Option<&Credential>, to: &std::path::Path, cancelled: &dyn Fn() -> bool) -> Result<Downloaded, String> {
    use std::io::{Read, Write};
    use ureq::ResponseExt;
    const RESUMES: usize = 5;
    let asked = |range: Option<String>| {
        called(url, credential, |at| {
            let request = headers.iter().fold(download_agent().get(at).header("Accept-Encoding", "identity"), |r, (name, value)| r.header(*name, *value));
            match &range {
                Some(range) => request.header("Range", range),
                None => request,
            }
        })
    };
    let mut resp = asked(None)?;
    let status = resp.status().as_u16();
    let header = |resp: &ureq::http::Response<ureq::Body>, name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let mut got = Downloaded {
        unchanged: status == 304,
        from: resp.get_uri().to_string(),
        size: 0,
        etag: header(&resp, "etag"),
        modified: header(&resp, "last-modified"),
        content_type: header(&resp, "content-type").unwrap_or_default().to_ascii_lowercase(),
    };
    if got.unchanged {
        return Ok(got);
    }
    if !(200..300).contains(&status) {
        let mut head = Vec::new();
        let _ = resp.body_mut().with_config().limit(4096).reader().read_to_end(&mut head);
        let text = String::from_utf8_lossy(&head);
        let detail = service_error(&text).unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("HTTP {status} van {} — {}", host_of(url), detail.trim()));
    }
    let resumable = header(&resp, "accept-ranges").is_some_and(|r| r.contains("bytes")) && header(&resp, "content-encoding").is_none_or(|e| e == "identity");
    let mut file = std::io::BufWriter::new(std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?);
    let mut buffer = vec![0u8; 1 << 16];
    let mut resumes = 0;
    loop {
        let mut reader = resp.body_mut().with_config().limit(u64::MAX).reader();
        let broke = loop {
            if cancelled() {
                return Err("cancelled".into());
            }
            match reader.read(&mut buffer) {
                Ok(0) => break None,
                Ok(n) => {
                    file.write_all(&buffer[..n]).map_err(|e| format!("{}: {e}", to.display()))?;
                    got.size += n as u64;
                }
                Err(e) => break Some(format!("{}: {e}", host_of(url))),
            }
        };
        let Some(error) = broke else { break };
        if !resumable || resumes == RESUMES || got.size == 0 {
            return Err(error);
        }
        resumes += 1;
        resp = asked(Some(format!("bytes={}-", got.size)))?;
        let continues = header(&resp, "content-range").is_some_and(|r| r.starts_with(&format!("bytes {}-", got.size)));
        let same = header(&resp, "etag") == got.etag && header(&resp, "last-modified") == got.modified;
        if resp.status().as_u16() != 206 || !continues || !same {
            return Err(error);
        }
    }
    file.flush().map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(got)
}

pub fn is_client_error(error: &str) -> bool {
    error.starts_with("HTTP 4")
}

pub fn is_refused(error: &str) -> bool {
    ["HTTP 401 ", "HTTP 403 ", "HTTP 407 ", "HTTP 429 "].iter().any(|code| error.starts_with(code))
}

pub fn is_missing(error: &str) -> bool {
    is_client_error(error) && !is_refused(error)
}

pub fn get(url: &str) -> Result<Fetched, String> {
    get_with(url, &[])
}

pub fn get_with(url: &str, headers: &[(&str, &str)]) -> Result<Fetched, String> {
    get_signed(url, headers, None)
}

pub fn get_signed(url: &str, headers: &[(&str, &str)], credential: Option<&Credential>) -> Result<Fetched, String> {
    let response = called(url, credential, |at| headers.iter().fold(default_agent().get(at).header("Accept-Language", "nl,en"), |r, (name, value)| r.header(*name, *value)));
    finish(url, response)
}

pub struct Credential<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub in_query: bool,
    pub origins: Vec<String>,
}

impl<'a> Credential<'a> {
    pub fn reaches(&self, url: &str) -> bool {
        origin(url).is_some_and(|o| self.origins.contains(&o))
    }

    fn on(&self, url: &str) -> (String, Option<(&'a str, &'a str)>) {
        match (self.reaches(url), self.in_query) {
            (false, _) => (url.to_owned(), None),
            (true, true) => (with_params(url, &[(self.name, self.value.to_owned())]), None),
            (true, false) => (url.to_owned(), Some((self.name, self.value))),
        }
    }
}

pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port.parse::<u16>().ok()?),
        _ => (authority, match scheme.as_str() {
            "http" => 80,
            "https" => 443,
            _ => return None,
        }),
    };
    (!host.is_empty()).then(|| format!("{scheme}://{}:{port}", host.to_ascii_lowercase()))
}

pub fn joined(base: &str, link: &str) -> String {
    let path = base.split(['?', '#']).next().unwrap_or(base);
    let scheme_end = path.find("://").map_or(0, |i| i + 3);
    let site = &path[..path[scheme_end..].find('/').map_or(path.len(), |i| scheme_end + i)];
    if link.contains("://") {
        link.to_owned()
    } else if let Some(rest) = link.strip_prefix("//") {
        format!("{}//{rest}", &path[..scheme_end.saturating_sub(2)])
    } else if link.starts_with('/') {
        format!("{site}{link}")
    } else if link.starts_with('?') {
        format!("{path}{link}")
    } else {
        let folder = if path.len() > site.len() { path.rsplit_once('/').map_or(path, |(folder, _)| folder) } else { path };
        format!("{folder}/{link}")
    }
}

const HOPS: usize = 10;

fn called(url: &str, credential: Option<&Credential>, request: impl Fn(&str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<ureq::http::Response<ureq::Body>, String> {
    let Some(credential) = credential else {
        return request(url).call().map_err(|e| format!("{}: {e}", host_of(url)));
    };
    let mut at = url.to_owned();
    for _ in 0..=HOPS {
        let (sent, header) = credential.on(&at);
        let asked = match header {
            Some((name, value)) => request(&sent).header(name, value),
            None => request(&sent),
        };
        let response = asked.config().max_redirects(0).build().call().map_err(|e| format!("{}: {e}", host_of(&at)))?;
        let onward = matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
            .then(|| response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_owned))
            .flatten();
        match onward {
            Some(location) => at = joined(&at, &location),
            None => return Ok(response),
        }
    }
    Err(format!("{}: {}", host_of(url), crate::lang::tr("te vaak doorgestuurd", "redirected too often")))
}

pub fn get_start(url: &str, headers: &[(&str, &str)], most: u64) -> Result<Fetched, String> {
    use std::io::Read;
    let request = headers.iter().fold(default_agent().get(url).header("Accept-Language", "nl,en"), |r, (name, value)| r.header(*name, *value));
    let mut resp = request.call().map_err(|e| format!("{}: {e}", host_of(url)))?;
    let reached = { use ureq::ResponseExt; resp.get_uri().to_string() };
    let status = resp.status().as_u16();
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let (content_type, content_crs) = (header("content-type").unwrap_or_default().to_ascii_lowercase(), header("content-crs").map(|v| v.trim().trim_matches(['<', '>']).to_string()));
    let mut body = Vec::new();
    resp.body_mut().with_config().limit(u64::MAX).reader().take(most).read_to_end(&mut body).map_err(|e| format!("{}: {e}", host_of(url)))?;
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&body);
        let detail = service_error(&text).unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("HTTP {status} van {} — {}", host_of(url), detail.trim()));
    }
    Ok(Fetched { content_type, content_crs, body, url: reached })
}

pub fn download(url: &str, wanted: &dyn Fn(u64, Option<u64>) -> bool) -> Result<Vec<u8>, String> {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        Agent::config_builder()
            .timeout_connect(Some(DOWNLOAD_IDLE_LIMIT))
            .timeout_recv_response(Some(DOWNLOAD_IDLE_LIMIT))
            .timeout_per_read(Some(DOWNLOAD_IDLE_LIMIT))
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            .build()
            .into()
    });
    let mut resp = agent.get(url).call().map_err(|e| format!("{}: {e}", host_of(url)))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} van {}", host_of(url)));
    }
    let total = resp.body().content_length();
    let mut reader = resp.body_mut().with_config().limit(MAX_BODY).reader();
    let mut body = Vec::with_capacity(total.unwrap_or(0).min(MAX_BODY) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut chunk).map_err(|e| format!("{}: {e}", host_of(url)))?;
        if n == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&chunk[..n]);
        if !wanted(body.len() as u64, total) {
            return Err(format!("{}: {}", host_of(url), crate::lang::tr("niet meer nodig", "no longer needed")));
        }
    }
}

pub fn get_text(url: &str) -> Result<String, String> {
    let f = get(url)?;
    Ok(decode_text(f.body))
}

pub fn decode_text(body: Vec<u8>) -> String {
    match String::from_utf8(body) {
        Ok(s) => s,
        Err(e) => {
            let text: String = e.into_bytes().iter().map(|b| *b as char).collect();
            match text.find("?>").filter(|_| text.starts_with("<?xml")) {
                Some(end) => {
                    let decl = &text[..end];
                    let fixed = ["ISO-8859-1", "iso-8859-1", "ISO-8859-15", "windows-1252", "Windows-1252"].iter().fold(decl.to_string(), |d, enc| d.replace(enc, "UTF-8"));
                    format!("{fixed}{}", &text[end..])
                }
                None => text,
            }
        }
    }
}

pub fn get_json(url: &str) -> Result<serde_json::Value, String> {
    let text = get_text(url)?;
    serde_json::from_str(&text).map_err(|e| {
        service_error(&text).unwrap_or_else(|| format!("{}: ongeldige JSON ({e})", host_of(url)))
    })
}

pub fn get_range(url: &str, start: u64, end: u64) -> Result<Vec<u8>, String> {
    let range = format!("bytes={start}-{end}");
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 * attempt));
        }
        match finish(url, default_agent().get(url).header("Range", &range).call().map_err(|e| format!("{}: {e}", host_of(url)))) {
            Ok(f) => return Ok(f.body),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub fn content_length(url: &str) -> Result<u64, String> {
    let resp = default_agent().head(url).call().map_err(|e| format!("{}: {e}", host_of(url)))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} van {}", host_of(url)));
    }
    resp.headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{}: geen bestandsgrootte", host_of(url)))
}

pub struct Answer {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Timeout,
    HostNotFound,
    Other(String),
}

fn transport(e: ureq::Error) -> Transport {
    match e {
        ureq::Error::Timeout(_) => Transport::Timeout,
        ureq::Error::HostNotFound => Transport::HostNotFound,
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => Transport::Timeout,
        ureq::Error::Io(io) if io.to_string().contains("lookup address") || io.to_string().contains("No such host") => Transport::HostNotFound,
        e => Transport::Other(e.to_string()),
    }
}

fn retry_after(value: &str, now: chrono::DateTime<chrono::Utc>) -> Option<u64> {
    let value = value.trim();
    value.parse().ok().or_else(|| {
        let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
        Some((at.with_timezone(&chrono::Utc) - now).num_seconds().max(0) as u64)
    })
}

pub fn post_form(url: &str, form: &[(&str, &str)], timeout_s: u64) -> Result<Answer, Transport> {
    let mut resp = agent(timeout_s).post(url).send_form(form.iter().copied()).map_err(transport)?;
    let status = resp.status().as_u16();
    let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| retry_after(v, chrono::Utc::now()));
    if !(200..300).contains(&status) {
        return Ok(Answer { status, retry_after, body: Vec::new() });
    }
    let body = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(transport)?;
    Ok(Answer { status, retry_after, body })
}

pub fn post_json(url: &str, body: &serde_json::Value, timeout_s: u64) -> Result<Fetched, String> {
    finish(url, agent(timeout_s).post(url).header("Content-Type", "application/json").header("Accept-Language", "nl,en").send(body.to_string()).map_err(|e| format!("{}: {e}", host_of(url))))
}

pub fn get_image(url: &str) -> Result<Vec<u8>, String> {
    let f = get(url)?;
    if !f.content_type.starts_with("image/") {
        let text = String::from_utf8_lossy(&f.body);
        return Err(service_error(&text).unwrap_or_else(|| {
            format!("server gaf geen afbeelding terug ({})", if f.content_type.is_empty() { "onbekend type" } else { &f.content_type })
        }));
    }
    Ok(f.body)
}

pub fn service_error(text: &str) -> Option<String> {
    for tag in ["<ServiceException>", "<ServiceException ", ":ServiceException>", ":ServiceException ", ":ExceptionText>", "<ExceptionText>", ":rejectionReason>"] {
        let Some(open) = text.find(tag) else { continue };
        let Some(start) = text[open..].find('>').map(|i| open + i + 1) else { continue };
        let Some(end) = text[start..].find("</").map(|i| start + i) else { continue };
        let msg = text[start..end].replace("<![CDATA[", "").replace("]]>", "");
        let msg = msg.trim();
        if !msg.is_empty() {
            return Some(msg.to_string());
        }
    }
    None
}

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn with_params(base: &str, params: &[(&str, String)]) -> String {
    let (path, query) = base.split_once('?').unwrap_or((base, ""));
    let mut kept: Vec<String> = query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .filter(|kv| {
            let k = kv.split('=').next().unwrap_or("");
            !params.iter().any(|(p, _)| p.eq_ignore_ascii_case(k))
        })
        .map(str::to_string)
        .collect();
    kept.extend(params.iter().map(|(k, v)| format!("{k}={}", encode(v))));
    format!("{path}?{}", kept.join("&"))
}

pub fn clean_service_url(url: &str) -> String {
    let url = url.trim();
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .filter(|kv| {
            let k = kv.split('=').next().unwrap_or("").to_ascii_lowercase();
            !matches!(
                k.as_str(),
                "service" | "request" | "version" | "layers" | "typename" | "typenames" | "bbox" | "srs" | "crs"
                    | "format" | "width" | "height" | "styles" | "outputformat"
            )
        })
        .collect();
    if kept.is_empty() { path.to_string() } else { format!("{path}?{}", kept.join("&")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_text() {
        let t = decode_text(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>Espa\xf1a</a>".to_vec());
        assert_eq!(t, "<?xml version=\"1.0\" encoding=\"UTF-8\"?><a>España</a>");
    }

    #[test]
    fn params_replace_existing_case_insensitively() {
        let u = with_params("https://x/wms?map=a&SERVICE=WMS", &[("service", "WFS".into()), ("bbox", "1,2".into())]);
        assert_eq!(u, "https://x/wms?map=a&service=WFS&bbox=1%2C2");
    }

    #[test]
    fn missing_is_kept_apart_from_refused() {
        assert!(is_missing("HTTP 404 van tiles.example — Not Found"));
        assert!(is_missing("HTTP 400 van tiles.example — zoom out of range"));
        for code in [401, 403, 407, 429] {
            let error = format!("HTTP {code} van tiles.example — no");
            assert!(is_refused(&error) && !is_missing(&error), "{error}");
        }
        assert!(!is_missing("HTTP 500 van tiles.example — oops") && !is_missing("tiles.example: timeout"));
    }

    #[test]
    fn retry_after_takes_seconds_or_a_date() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z").unwrap().with_timezone(&chrono::Utc);
        assert_eq!(retry_after(" 120 ", now), Some(120));
        assert_eq!(retry_after("Tue, 01 Dec 2026 10:01:30 GMT", now), Some(90));
        assert_eq!(retry_after("Tue, 01 Dec 2026 09:59:00 GMT", now), Some(0));
        assert_eq!(retry_after("soon", now), None);
    }

    #[test]
    fn exception_text_is_extracted() {
        let xml = "<ows:ExceptionReport><ows:Exception><ows:ExceptionText>Bad layer</ows:ExceptionText></ows:Exception></ows:ExceptionReport>";
        assert_eq!(service_error(xml).as_deref(), Some("Bad layer"));
    }
}

