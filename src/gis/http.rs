use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ureq::Agent;

use super::reach::{self, agent_that_reaches, Nearness};
use super::routes::Routes;
use super::secret::Secret;
use crate::lang::tr;
use crate::sources::{draft_copy, people};

const USER_AGENT: &str = concat!(
    "OpenInfra/",
    env!("CARGO_PKG_VERSION"),
    " (Open CAD Studio plugin)"
);
const MAX_BODY: u64 = 256 * 1024 * 1024;
pub(super) const DOWNLOAD_IDLE_LIMIT: Duration = Duration::from_secs(30);

const CONNECT_LIMIT: Duration = Duration::from_secs(12);
const FIRST_LOOK_LIMIT: Duration = Duration::from_secs(40);

fn agent(up_to: Nearness, timeout_s: u64) -> Agent {
    agent_that_reaches(
        up_to,
        Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(timeout_s)))
            .max_idle_connections_per_host(super::downloads::CONNECTIONS)
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            .build(),
    )
}

fn default_agent(up_to: Nearness) -> &'static Agent {
    static AGENTS: [OnceLock<Agent>; 3] = [const { OnceLock::new() }; 3];
    AGENTS[up_to as usize].get_or_init(|| agent(up_to, 120))
}

#[derive(Clone)]
pub struct Fetched {
    pub status: u16,
    pub content_type: String,
    pub content_crs: Option<String>,
    pub body: Vec<u8>,
    pub url: String,
    pub retry_after: Option<u64>,
}

impl Fetched {
    pub fn web_page(&self) -> Option<String> {
        const LONGEST: usize = 160;
        let text = String::from_utf8_lossy(&self.body[..self.body.len().min(1 << 16)]);
        super::web::is_page(&text).then(|| without_tags(&text).chars().take(LONGEST).collect())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standing {
    pub address: String,
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

impl Standing {
    fn told_by(response: &Response) -> Standing {
        let within = said_in(response, "content-range").and_then(|said| Some(said.rsplit_once('/')?.1.parse().ok()));
        Standing {
            address: String::new(),
            size: within.unwrap_or_else(|| said_in(response, "content-length").and_then(|v| v.parse().ok())),
            etag: said_in(response, "etag"),
            modified: said_in(response, "last-modified"),
        }
    }

    pub fn names_a_version(&self) -> bool {
        self.etag.is_some() || self.modified.is_some()
    }

    fn names_the_version_of(&self, other: &Standing) -> Option<bool> {
        let agree = |one: &Option<String>, other: &Option<String>| one.as_ref().zip(other.as_ref()).map(|(a, b)| a == b);
        agree(&self.etag, &other.etag).or_else(|| agree(&self.modified, &other.modified))
    }

    pub fn is_same_as(&self, other: &Standing) -> bool {
        self.size.zip(other.size).is_none_or(|(a, b)| a == b) && self.names_the_version_of(other).unwrap_or(true)
    }

    pub fn is_proven_same_as(&self, other: &Standing) -> bool {
        self.is_same_as(other) && self.names_the_version_of(other).is_some()
    }

    fn if_range(&self) -> Option<&str> {
        self.etag.as_deref().filter(|etag| !etag.starts_with("W/")).or(self.modified.as_deref())
    }
}

pub enum Ranged {
    Given(Vec<(u64, Vec<u8>)>),
    OnlyWhole,
    Renewed,
}

fn first_byte(content_range: &str) -> Option<(u64, u64)> {
    let (start, end) = content_range.trim().strip_prefix("bytes")?.trim().split_once('/')?.0.split_once('-')?;
    let (start, end): (u64, u64) = (start.trim().parse().ok()?, end.trim().parse().ok()?);
    (start <= end).then_some((start, end - start + 1))
}

fn found(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes.windows(wanted.len()).position(|window| window == wanted)
}

fn pieces_apart(body: &[u8]) -> Option<Vec<(u64, Vec<u8>)>> {
    const END_OF_HEAD: &[u8] = b"\r\n\r\n";
    let mut pieces = Vec::new();
    let mut rest = body;
    while let Some(at) = found(rest, END_OF_HEAD) {
        let head = String::from_utf8_lossy(&rest[..at]).to_ascii_lowercase();
        let (start, length) = head.lines().find_map(|line| first_byte(line.strip_prefix("content-range:")?))?;
        let from = at + END_OF_HEAD.len();
        let to = from + usize::try_from(length).ok()?;
        pieces.push((start, rest.get(from..to)?.to_vec()));
        rest = &rest[to..];
    }
    (!pieces.is_empty()).then_some(pieces)
}

fn host_of(url: &str) -> &str {
    url.split("://").nth(1).and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or(url)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub status: Option<u16>,
    pub withheld: bool,
    pub firewall: bool,
    pub unanswered: bool,
    pub unasked: bool,
    pub asks: bool,
    pub nothing_there: bool,
    pub retry_after: Option<u64>,
    pub silence: Duration,
    said: String,
    markup: bool,
}

impl Error {
    pub(super) fn nothing_there(says: &str) -> Error {
        Error { nothing_there: true, ..says.into() }
    }

    pub(super) fn asks_for_a_yes(says: String) -> Error {
        Error { asks: true, ..says.into() }
    }

    fn unanswered(url: &str, why: impl std::fmt::Display) -> Error {
        Error { status: None, withheld: false, firewall: false, unanswered: true, unasked: false, asks: false, nothing_there: false, markup: false, retry_after: None, silence: Duration::ZERO, said: format!("{}: {why}", host_of(url)) }
    }

    fn fell_silent(&self) -> bool { self.unanswered && self.silence >= DOWNLOAD_IDLE_LIMIT }

    fn or_silence_of(self, url: &str) -> Error {
        if !self.fell_silent() { return self; }
        let why = format!("{} {} s", tr("geen gegevens meer ontvangen in", "no data received for"), DOWNLOAD_IDLE_LIMIT.as_secs());
        Error { silence: self.silence, ..Error::unanswered(url, why) }
    }

    fn unanswered_by_the_proxy(proxy: String) -> Error {
        let says = crate::lang::tr_format!("De proxy {proxy} van deze computer geeft geen antwoord; de leverancier is niet bereikt. Klopt het adres in HTTPS_PROXY of HTTP_PROXY nog?", "The proxy {proxy} of this computer does not answer; the supplier was not reached. Is the address in HTTPS_PROXY or HTTP_PROXY still right?");
        Error { unanswered: true, ..says.into() }
    }

    fn answered(status: u16, url: &str, body: &str) -> Error {
        let host = host_of(url);
        let overloaded = matches!(status, 502..=504);
        let answer = match status {
            _ if overloaded => crate::lang::tr_format!("{host} is nu te druk of even niet bereikbaar (HTTP {status}); probeer het later opnieuw", "{host} is too busy or cannot be reached right now (HTTP {status}); try again later"),
            _ => crate::lang::tr_format!("HTTP {status} van {host}", "HTTP {status} from {host}"),
        };
        let says = |detail: String| match detail.trim() {
            "" => answer.clone(),
            detail => format!("{answer} — {detail}"),
        };
        let body = body.trim_start_matches('\u{feff}').trim_start();
        let explained = service_error(body);
        let markup = explained.is_none() && body.starts_with('<');
        let detail = explained.unwrap_or_else(|| if markup { page_text(body) } else { people::start_of(body, 160) });
        Error {
            status: Some(status),
            withheld: false,
            firewall: status != 429 && is_firewall_page(body),
            unanswered: false,
            unasked: false,
            asks: false,
            nothing_there: false,
            retry_after: None,
            silence: Duration::ZERO,
            markup: markup && !["api key", "api-key", "apikey"].iter().any(|key| detail.to_ascii_lowercase().contains(key)),
            said: if overloaded && markup { answer } else { says(detail) },
        }
    }

    pub fn told(self, change: impl Fn(&str) -> String) -> Error {
        Error { said: change(&self.said), ..self }
    }

    pub fn in_plain_words(self) -> String {
        self.said
    }

    pub fn is_locked(&self) -> bool {
        !self.firewall && matches!(self.status, Some(401 | 403))
    }

    pub fn is_closed_page(&self) -> bool {
        self.firewall || self.status == Some(403) && self.markup
    }

    pub fn is_refused(&self) -> bool {
        self.firewall || matches!(self.status, Some(401 | 403 | 407 | 429))
    }

    pub fn is_passing(&self) -> bool {
        !self.firewall && (self.unanswered || self.status.is_some_and(asks_to_try_again))
    }

    fn asks_for_a_moment(&self) -> Option<Duration> {
        let seconds = self.retry_after.filter(|_| self.is_passing() || self.status == Some(429))?;
        (seconds <= LONGEST_MOMENT).then(|| Duration::from_secs(seconds.max(1)))
    }

    pub fn is_missing(&self) -> bool {
        self.status.is_some_and(|s| (400..500).contains(&s)) && !self.is_refused() && !self.is_passing()
    }
}

pub fn asks_to_try_again(status: u16) -> bool {
    status >= 500 || matches!(status, 408 | 425)
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(said: String) -> Error {
        Error { status: None, withheld: false, firewall: false, unanswered: false, unasked: false, asks: false, nothing_there: false, markup: false, retry_after: None, silence: Duration::ZERO, said }
    }
}

impl From<&str> for Error {
    fn from(said: &str) -> Error {
        said.to_owned().into()
    }
}

impl From<Error> for String {
    fn from(error: Error) -> String {
        error.said
    }
}

#[derive(Clone)]
pub struct Downloaded {
    pub unchanged: bool,
    pub held_back: Option<u64>,
    pub from: String,
    pub size: u64,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub content_type: String,
}

fn download_agent(up_to: Nearness) -> &'static Agent {
    static AGENTS: [OnceLock<Agent>; 3] = [const { OnceLock::new() }; 3];
    AGENTS[up_to as usize].get_or_init(|| {
        agent_that_reaches(
            up_to,
            Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(30)))
                .timeout_recv_response(Some(Duration::from_secs(120)))
                .timeout_recv_body(Some(Duration::from_secs(3600)))
                .user_agent(USER_AGENT)
                .http_status_as_error(false)
                .build(),
        )
    })
}

#[derive(Clone, Debug)]
pub struct Credential {
    pub name: String,
    pub secret: Secret,
    pub in_query: bool,
    pub origins: Vec<String>,
}

impl Credential {
    pub fn reaches(&self, url: &str) -> bool {
        origin(url).is_some_and(|o| self.origins.contains(&o))
    }

    fn taken_out_of(&self, url: &str) -> String {
        let Some((path, query)) = url.split_once('?') else { return url.to_owned() };
        let kept: Vec<&str> = query.split('&').filter(|pair| !pair.is_empty() && !self.secret.is_in(pair)).collect();
        if kept.is_empty() { path.to_owned() } else { format!("{path}?{}", kept.join("&")) }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Asker {
    Anybody,
    Alike { key: Option<u64>, asking: Asking, address: Option<String> },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Asking {
    Service,
    ServiceByPost,
    AboutFile,
    File,
    HowLong,
}

impl Asking {
    fn is_one_file(self) -> bool {
        matches!(self, Asking::AboutFile | Asking::File)
    }
}

struct Refusal {
    until: Instant,
    error: Error,
}

impl Refusal {
    fn says(&self, asker: &Asker) -> Option<Error> {
        let left = self.until.checked_duration_since(Instant::now())?;
        let again = (chrono::Local::now() + left).format("%H:%M:%S");
        let until = match asker {
            Asker::Alike { address: Some(_), .. } => tr("dit adres wordt niet opnieuw gevraagd tot", "this address is not asked for again until"),
            _ => tr("aan deze server wordt niets meer gevraagd tot", "nothing more is asked of this server until"),
        };
        Some(self.error.clone().told(|said| format!("{said} · {until} {again}")))
    }

    fn remembered(&self, asker: &Asker) -> Option<Error> {
        let left = self.until.checked_duration_since(Instant::now())?.as_secs() + 1;
        Some(Error { retry_after: Some(left), silence: Duration::ZERO, unasked: true, ..self.says(asker)? })
    }
}

static REFUSALS: Mutex<BTreeMap<(String, Asker), Refusal>> = Mutex::new(BTreeMap::new());

const LEFT_ALONE: u64 = 120;
const LONGEST_LEFT_ALONE: u64 = 3600;
const LONGEST_MOMENT: u64 = 10;
const MOMENTS: usize = 2;

fn wait(span: Duration) {
    let until = Instant::now() + span;
    while Instant::now() < until && !crate::things::stopping() {
        std::thread::sleep(Duration::from_millis(50).min(until.saturating_duration_since(Instant::now())));
    }
}

type Request = ureq::RequestBuilder<ureq::typestate::WithoutBody>;
type Response = ureq::http::Response<ureq::Body>;

fn unless_silent(request: Request) -> Request {
    request.config().timeout_connect(Some(CONNECT_LIMIT)).timeout_recv_response(Some(DOWNLOAD_IDLE_LIMIT)).timeout_per_read(Some(DOWNLOAD_IDLE_LIMIT)).build()
}

fn said_in(response: &Response, name: &str) -> Option<String> {
    response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

const HOPS: usize = 10;

fn carrying<B>(request: ureq::RequestBuilder<B>, key: Option<(&str, &str)>) -> ureq::RequestBuilder<B> {
    match key {
        Some((name, value)) => request.header(name, value),
        None => request,
    }.config().max_redirects(0).build()
}

#[derive(Clone)]
struct Silence(Duration);

#[derive(Clone)]
struct Asked {
    url: String,
    asking: Asking,
}

impl Asked {
    fn with(response: &Response) -> Asked {
        response.extensions().get().cloned().expect("follow notes what it asked")
    }
}

fn heard(send: impl FnOnce() -> Result<Response, ureq::Error>) -> Result<Response, (ureq::Error, Duration)> {
    let asked = Instant::now();
    let mut response = send().map_err(|e| (e, asked.elapsed()))?;
    response.extensions_mut().insert(Silence(asked.elapsed()));
    Ok(response)
}

struct Rationed<'a, R> {
    from: R,
    allowance: Option<&'a AtomicU64>,
}

impl<R: std::io::Read> std::io::Read for Rationed<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.from.read(buf)?;
        let Some(allowance) = self.allowance else { return Ok(read) };
        let taken = allowance.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(read as u64));
        taken.map(|_| read).map_err(|_| {
            allowance.store(0, Ordering::Relaxed);
            std::io::Error::other(tr("de afgesproken hoeveelheid is op", "the agreed amount is used up"))
        })
    }
}

struct Listening<R> {
    from: R,
    heard: Instant,
}

impl<R: std::io::Read> std::io::Read for Listening<R> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let read = self.from.read(into)?;
        self.heard = Instant::now();
        Ok(read)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Place {
    path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    within: Option<PathBuf>,
}

impl Place {
    pub fn picked(path: &Path) -> Place {
        Place { path: path.to_owned(), within: None }
    }

    pub fn beside(folder: &Path, name: &str) -> std::io::Result<Place> {
        Ok(Place { path: folder.join(name), within: Some(folder.canonicalize()?) })
    }

    pub(crate) fn companion(&self, ending: &std::ffi::OsStr) -> std::io::Result<Place> {
        let within = self.within.clone().map_or_else(|| self.path.parent().unwrap_or(Path::new("")).canonicalize(), Ok)?;
        Ok(Place { path: self.path.with_extension(ending), within: Some(within) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn is_the_file_of(&self, other: &Place) -> bool {
        self.path == other.path || self.id().is_some_and(|id| Some(id) == other.id())
    }

    pub fn id(&self) -> Option<FileId> {
        let file = self.open().ok()?;
        let (volume, index) = file_id(&file)?;
        let created = file.metadata().ok()?.created().ok();
        Some(FileId { volume, index, created })
    }

    pub fn open(&self) -> std::io::Result<std::fs::File> {
        if !std::fs::metadata(&self.path)?.is_file() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let file = std::fs::File::open(&self.path)?;
        let outside = |folder: &PathBuf| Ok::<_, std::io::Error>(really_at(&file, &self.path)?.parent() != Some(folder.as_path()));
        if self.within.as_ref().map_or(Ok(false), outside)? {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} · {}", self.name(), tr("dit is een verwijzing naar een plek buiten de map van het formulier en wordt niet gelezen", "this is a link to a place outside the folder of the form and is not read"))));
        }
        Ok(file)
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
pub struct FileId {
    volume: u64,
    index: u64,
    created: Option<std::time::SystemTime>,
}

#[cfg(unix)]
fn file_id(file: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let data = file.metadata().ok()?;
    (data.ino() != 0).then_some((data.dev(), data.ino()))
}

#[cfg(windows)]
fn file_id(file: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut data) } == 0 {
        return None;
    }
    let index = (u64::from(data.nFileIndexHigh) << 32) | u64::from(data.nFileIndexLow);
    (index != 0).then_some((u64::from(data.dwVolumeSerialNumber), index))
}

#[cfg(target_os = "linux")]
fn really_at(file: &std::fs::File, _: &Path) -> std::io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(file)))
}

#[cfg(windows)]
fn really_at(file: &std::fs::File, _: &Path) -> std::io::Result<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    let mut name = vec![0u16; 1 << 15];
    let length = unsafe { windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    match name.get(..length) {
        Some(name) if length > 0 => Ok(std::ffi::OsString::from_wide(name).into()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn really_at(file: &std::fs::File, path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let real = path.canonicalize()?;
    let (opened, there) = (file.metadata()?, std::fs::symlink_metadata(&real)?);
    if (opened.dev(), opened.ino()) == (there.dev(), there.ino()) { Ok(real) } else { Err(std::io::ErrorKind::PermissionDenied.into()) }
}

#[derive(Clone, Debug)]
pub struct OwnFile {
    pub name: String,
    pub place: Result<Place, String>,
}

impl OwnFile {
    fn asked_for(&self, url: &str) -> Option<Result<Place, Error>> {
        let beside_it = || Path::new(url).file_stem() == Path::new(&self.name).file_stem();
        let ending = Path::new(url).extension().filter(|_| !url.contains('/') && beside_it())?;
        let place = self.place.clone().map_err(Error::from);
        Some(if url == self.name { place } else { place.and_then(|place| place.companion(ending).map_err(|e| Error::from(format!("{url}: {e}")))) })
    }
}

fn spans_of(range: &str, size: u64) -> Vec<std::ops::Range<u64>> {
    range.trim_start_matches("bytes=").split(',').filter_map(|span| {
        let (first, last) = span.trim().split_once('-')?;
        let first: u64 = first.parse().ok()?;
        let last = if last.is_empty() { size.checked_sub(1)? } else { last.parse().ok()? };
        (first < size && first <= last).then(|| first..size.min(last + 1))
    }).collect()
}

fn from_disk(place: &Place, headers: Option<&ureq::http::HeaderMap>, asking: Asking) -> std::io::Result<Response> {
    use std::io::{Read, Seek, SeekFrom};
    const BETWEEN: &str = "next";
    let mut file = match place.open() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(response(404, &[], ureq::Body::builder().data(""))),
        file => file?,
    };
    let about = file.metadata()?;
    let size = about.len();
    let written = chrono::DateTime::<chrono::Utc>::from(about.modified()?);
    let etag = format!("\"{size:x}-{:x}\"", written.timestamp_micros());
    let standing = [("etag", etag.clone()), ("last-modified", written.format("%a, %d %b %Y %H:%M:%S GMT").to_string()), ("accept-ranges", "bytes".to_owned())];
    let answer = |status: u16, more: &[(&str, String)], body: ureq::Body| response(status, &[&standing, more].concat(), body);
    let told = |name: &str| headers.and_then(|headers| headers.get(name)).and_then(|value| value.to_str().ok());
    if told("if-none-match") == Some(etag.as_str()) {
        return Ok(answer(304, &[], ureq::Body::builder().data("")));
    }
    let length = |bytes: u64| ("content-length", bytes.to_string());
    if asking == Asking::AboutFile {
        return Ok(answer(200, &[length(size)], ureq::Body::builder().data("")));
    }
    let Some(range) = told("range").filter(|_| told("if-range").is_none_or(|version| version == etag)) else {
        return Ok(answer(200, &[length(size)], ureq::Body::builder().reader(file)));
    };
    let within = |span: &std::ops::Range<u64>| format!("bytes {}-{}/{size}", span.start, span.end - 1);
    match spans_of(range, size).as_slice() {
        [] => Ok(answer(416, &[], ureq::Body::builder().data(""))),
        [one] => {
            file.seek(SeekFrom::Start(one.start))?;
            Ok(answer(206, &[length(one.end - one.start), ("content-range", within(one))], ureq::Body::builder().reader(file.take(one.end - one.start))))
        }
        several => {
            let mut body = Vec::new();
            for span in several {
                body.extend(format!("--{BETWEEN}\r\nContent-Range: {}\r\n\r\n", within(span)).into_bytes());
                file.seek(SeekFrom::Start(span.start))?;
                file.by_ref().take(span.end - span.start).read_to_end(&mut body)?;
                body.extend(b"\r\n");
            }
            body.extend(format!("--{BETWEEN}--\r\n").into_bytes());
            Ok(answer(206, &[("content-type", format!("multipart/byteranges; boundary={BETWEEN}"))], ureq::Body::builder().data(body)))
        }
    }
}

fn response(status: u16, headers: &[(&str, String)], body: ureq::Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = ureq::http::StatusCode::from_u16(status).expect("a status that exists");
    for (name, value) in headers {
        let named = ureq::http::HeaderName::from_bytes(name.as_bytes()).ok();
        if let Some((name, value)) = named.zip(ureq::http::HeaderValue::from_str(value).ok()) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

#[derive(Clone, Debug)]
pub struct Caller {
    credential: Option<Credential>,
    own: Option<OwnFile>,
    guessing: bool,
    one_left: Option<Arc<AtomicBool>>,
    way: Way,
    signed: Option<Arc<Mutex<Signed>>>,
}

#[derive(Debug, Default)]
struct Signed {
    filed_under: BTreeMap<String, String>,
    secrets: BTreeSet<String>,
}

#[derive(Clone, Debug)]
enum Way {
    AsTyped,
    NoNearerThan(Nearness),
    Of(Arc<Routes>),
}

impl Way {
    fn to(&self, at: String, start: &str, hop: usize) -> Result<(String, Nearness), String> {
        match self {
            Way::AsTyped if hop == 0 => Ok((at, Nearness::ThisComputer)),
            Way::AsTyped => Ok((at, Nearness::of_the_host_in(start).unwrap_or_default())),
            Way::NoNearerThan(up_to) => Ok((at, *up_to)),
            Way::Of(routes) => routes.way_to(&at),
        }
    }

    fn answered_from(&self, at: &str) {
        if let Way::Of(routes) = self {
            routes.answered_from(at);
        }
    }

    fn too_near(&self, at: &str, found: Nearness) -> Error {
        match self {
            Way::Of(routes) => routes.too_near(at, found),
            _ => super::routes::led_too_near(at, found).into(),
        }
    }
}

impl Caller {
    pub const ANONYMOUS: Caller = Caller { credential: None, own: None, guessing: false, one_left: None, way: Way::AsTyped, signed: None };

    pub fn no_nearer_than(up_to: Nearness) -> Caller {
        Caller { way: Way::NoNearerThan(up_to), ..Caller::ANONYMOUS }
    }

    pub(crate) fn one_request(self) -> Caller {
        Caller { one_left: Some(Arc::new(AtomicBool::new(true))), ..self }
    }

    pub(crate) fn may_retry(&self) -> bool {
        self.one_left.is_none()
    }

    pub fn guessing(self) -> Caller {
        Caller { guessing: true, ..self }
    }

    pub fn with_key(&self, credential: Option<Credential>) -> Caller {
        Caller { credential, ..self.clone() }
    }

    pub fn along(self, routes: Routes) -> Caller {
        Caller { way: Way::Of(Arc::new(routes)), signed: self.signed.or_else(|| Some(Arc::default())), ..self }
    }

    pub fn to_any_page(&self) -> Caller {
        match &self.way {
            Way::Of(routes) => self.clone().along(Routes { any_page: true, ..Routes::clone(routes) }),
            _ => self.clone(),
        }
    }

    pub fn with(credential: Option<Credential>) -> Caller {
        Caller { credential, ..Caller::ANONYMOUS }
    }

    pub fn reading(self, own: Option<OwnFile>) -> Caller {
        Caller { own, ..self }
    }

    pub fn reads_from_disk(&self, url: &str) -> bool {
        self.own.as_ref().is_some_and(|own| own.asked_for(url).is_some())
    }

    pub fn filed_under(&self, url: &str) -> String {
        match self.own.as_ref().and_then(|own| own.asked_for(url)) {
            Some(Ok(place)) => format!("file:{}", place.path.display()),
            _ => self.signed().and_then(|signed| signed.filed_under.get(url).cloned()).unwrap_or_else(|| url.to_owned()),
        }
    }

    fn signed(&self) -> Option<std::sync::MutexGuard<'_, Signed>> {
        self.signed.as_ref().map(|signed| signed.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn note_signed(&self, url: &str) {
        if let Some((mut signed, query)) = self.signed().zip(url.split_once('?').map(|(_, query)| query).filter(|_| is_signed(url))) {
            signed.secrets.extend(std::iter::once(query).chain(signing_pairs(query).map(|(_, value)| value)).flat_map(|text| [text.to_owned(), crate::sources::recognise::decoded(text)]).filter(|text| text.len() >= SHORTEST_SIGNATURE));
        }
    }

    pub fn file_signed(&self, url: &str, name: &str) {
        self.note_signed(url);
        if let Some(mut signed) = self.signed() {
            signed.filed_under.insert(url.to_owned(), name.to_owned());
        }
    }

    pub fn has_key(&self) -> bool {
        self.credential.is_some()
    }

    pub fn clean(&self, text: &str) -> String {
        let without_key = self.credential.as_ref().map_or_else(|| text.to_owned(), |c| c.secret.hidden_in(text));
        let Some(signed) = self.signed() else { return without_key };
        let mut longest_first: Vec<&String> = signed.secrets.iter().collect();
        longest_first.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        longest_first.into_iter().fold(without_key, |text, secret| if text.contains(secret.as_str()) { text.replace(secret.as_str(), "…") } else { text })
    }

    pub fn is_secret_in(&self, text: &str) -> bool {
        self.credential.as_ref().is_some_and(|c| c.secret.is_in(text))
    }

    pub fn without_key(&self, url: &str) -> String {
        self.credential.as_ref().map_or_else(|| url.to_owned(), |c| c.taken_out_of(url))
    }

    pub fn to_be_kept(&self, url: &str) -> String {
        let url = self.without_key(url);
        if is_signed(&url) { url.split('?').next().unwrap_or_default().to_owned() } else { url }
    }

    fn cleaned(&self, error: Error) -> Error {
        error.told(|said| self.clean(said))
    }

    fn asks_one_address(&self, asking: Asking) -> bool {
        self.guessing || asking.is_one_file()
    }

    fn alike(&self, url: &str, asking: Asking, address: Option<&str>) -> Asker {
        let key = self.credential.as_ref().filter(|c| c.reaches(url)).map(|c| {
            let mut key = DefaultHasher::new();
            c.secret.value.hash(&mut key);
            key.finish()
        });
        Asker::Alike { key, asking, address: address.map(str::to_owned) }
    }

    fn may_ask(&self, url: &str, asking: Asking) -> Result<(), Error> {
        if crate::things::stopping() {
            return Err(Error { unasked: true, retry_after: Some(1), ..tr("Afgebroken.", "Cancelled.").into() });
        }
        let Some(server) = origin(url).filter(|_| asking != Asking::HowLong) else { return Ok(()) };
        let refusals = REFUSALS.lock().unwrap_or_else(PoisonError::into_inner);
        let service = if asking.is_one_file() { Asking::Service } else { asking };
        let askers = [Asker::Anybody, self.alike(url, service, None), self.alike(url, asking, Some(url))];
        askers.into_iter().find_map(|asker| {
            let of = (server.clone(), asker);
            refusals.get(&of)?.remembered(&of.1)
        }).map_or(Ok(()), Err)
    }

    fn left_alone(&self, Asked { url, asking }: &Asked, error: Error) -> Error {
        let Some(server) = origin(url).filter(|_| error.is_refused()) else { return error };
        let span = Duration::from_secs(error.retry_after.unwrap_or(LEFT_ALONE).min(LONGEST_LEFT_ALONE));
        let address = Some(url.as_str()).filter(|_| self.asks_one_address(*asking));
        let asker = if error.is_locked() { self.alike(url, *asking, address) } else { Asker::Anybody };
        let refusal = Refusal { until: Instant::now() + span, error };
        let error = refusal.says(&asker).unwrap_or_else(|| refusal.error.clone());
        let mut refusals = REFUSALS.lock().unwrap_or_else(PoisonError::into_inner);
        refusals.retain(|_, known| known.until > Instant::now());
        refusals.insert((server, asker), refusal);
        error
    }

    pub fn told_how_long(&self, refused: &str, ask: &str, seconds_in: impl Fn(&str) -> Option<u64>) -> Option<u64> {
        let answer = self.follow(ask, Asking::HowLong, |up_to, at, key| carrying(default_agent(up_to).get(at), key).call()).and_then(|response| self.read(response, None)).ok()?;
        let seconds = seconds_in(&decode_text(answer.body))?;
        let mut refusals = REFUSALS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(refusal) = refusals.get_mut(&(origin(refused)?, Asker::Anybody)) {
            refusal.until = Instant::now() + Duration::from_secs(seconds.min(LONGEST_LEFT_ALONE));
        }
        Some(seconds)
    }

    fn refused(&self, status: u16, url: &str, body: &str) -> Error {
        let error = Error::answered(status, url, &self.clean(body));
        let withheld = error.is_locked() && self.credential.as_ref().is_some_and(|c| !c.reaches(url));
        self.cleaned(Error { withheld, ..error }).told(|said| match withheld {
            true => format!("{said} · {} {}", tr("de sleutel is niet meegestuurd, want key.origins noemt deze host niet:", "the key was not sent, because key.origins does not name this host:"), host_of(url)),
            false => said.to_owned(),
        })
    }

    fn call(&self, url: &str, asking: Asking, request: impl Fn(Nearness, &str) -> Request) -> Result<Response, Error> {
        const NOWHERE: &str = "http://localhost/";
        if let Some(place) = self.own.as_ref().and_then(|own| own.asked_for(url)) {
            let mut response = from_disk(&place?, request(Nearness::default(), NOWHERE).headers_ref(), asking).map_err(|e| Error::from(format!("{url}: {e}")))?;
            response.extensions_mut().insert(Asked { url: url.to_owned(), asking });
            return self.opened(response);
        }
        self.follow(url, asking, |up_to, at, key| carrying(request(up_to, at), key).call())
    }

    fn follow(&self, url: &str, asking: Asking, send: impl Fn(Nearness, &str, Option<(&str, &str)>) -> Result<Response, ureq::Error>) -> Result<Response, Error> {
        if let Some(error) = draft_copy::refused().filter(|error| !(error.is_locked() && self.has_key())) {
            return Err(error);
        }
        if !self.may_retry() {
            return self.once(url, asking, &send);
        }
        for _ in 0..MOMENTS {
            match self.once(url, asking, &send) {
                Err(error) if draft_copy::refused().is_none() && error.asks_for_a_moment().is_some() => error.asks_for_a_moment().into_iter().for_each(wait),
                answer => return answer,
            }
        }
        self.once(url, asking, &send)
    }

    fn once(&self, url: &str, asking: Asking, send: &impl Fn(Nearness, &str, Option<(&str, &str)>) -> Result<Response, ureq::Error>) -> Result<Response, Error> {
        let unreadable = |at: &str| self.cleaned(Error::unanswered(at, tr("geen leesbaar adres", "not a readable address")));
        let start = joined(url, "").ok_or_else(|| unreadable(url))?;
        let mut next = start.clone();
        for hop in 0..=HOPS {
            let (mut at, up_to) = self.way.to(next, &start, hop).map_err(|why| self.cleaned(why.into()))?;
            let credential = self.credential.as_ref().filter(|c| c.reaches(&at));
            at = if credential.is_some() { at } else { self.without_key(&at) };
            if credential.is_none() && self.is_secret_in(&at) {
                let why = tr("dit adres bevat de sleutel, maar key.origins noemt deze host niet; niet opgevraagd", "this address holds the key, but key.origins does not name this host; not requested");
                return Err(self.cleaned(Error::unanswered(&at, why)));
            }
            self.may_ask(&at, asking)?;
            if self.one_left.as_ref().is_some_and(|left| !left.swap(false, Ordering::Relaxed)) {
                return Err(tr("Geen extra verzoek na de tweede poging.", "No further request after the second attempt.").into());
            }
            let sent = heard(|| {
                reach::checked_before_a_proxy(&at, up_to)?;
                match credential {
                    Some(c) if c.in_query => send(up_to, &with_params(&at, &[(&c.name, c.secret.value.clone())]), None),
                    Some(c) => send(up_to, &at, Some((&c.name, &c.secret.value))),
                    None => send(up_to, &at, None),
                }
            });
            let mut response = sent.map_err(|(e, silence)| self.cleaned(match reach::too_near(&e) {
                Some(found) => self.way.too_near(&at, found),
                None => Error { silence, ..reach::silent_proxy(&at, &e).map_or_else(|| Error::unanswered(&at, e), Error::unanswered_by_the_proxy) },
            }))?;
            self.way.answered_from(&at);
            response.extensions_mut().insert(Asked { url: at.clone(), asking });
            let onward = matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308).then(|| said_in(&response, "location")).flatten();
            match onward {
                Some(location) => {
                    next = joined(&at, &location).ok_or_else(|| unreadable(&at))?;
                    self.note_signed(&next);
                }
                None => return self.opened(response),
            }
        }
        Err(self.cleaned(Error::unanswered(url, tr("te vaak doorgestuurd", "redirected too often"))))
    }

    fn reached(&self, response: &Response) -> String {
        self.without_key(&Asked::with(response).url)
    }

    fn opened(&self, mut response: Response) -> Result<Response, Error> {
        use std::io::Read;
        const EXPLANATION: u64 = 1 << 16;
        let status = response.status().as_u16();
        if matches!(status, 200..300 | 304) {
            return Ok(response);
        }
        let at = self.reached(&response);
        let retry_after = said_in(&response, "retry-after").and_then(|v| retry_after(&v, chrono::Utc::now()));
        let silence = response.extensions().get::<Silence>().map_or(Duration::ZERO, |s| s.0);
        let mut body = Vec::new();
        let _ = response.body_mut().with_config().limit(u64::MAX).reader().take(EXPLANATION).read_to_end(&mut body);
        let error = self.left_alone(&Asked::with(&response), Error { retry_after, silence, ..self.refused(status, &at, &String::from_utf8_lossy(&body)) });
        if Asked::with(&response).asking != Asking::AboutFile {
            draft_copy::stop(&error);
        }
        Err(error)
    }

    fn read(&self, response: Response, most: Option<u64>) -> Result<Fetched, Error> {
        self.read_within(response, most, None, None)
    }

    fn read_within(&self, mut response: Response, most: Option<u64>, allowance: Option<&AtomicU64>, preview: Option<&str>) -> Result<Fetched, Error> {
        use std::io::Read;
        let asked = Asked::with(&response);
        let status = response.status().as_u16();
        let content_type = said_in(&response, "content-type").unwrap_or_default().to_ascii_lowercase();
        let content_crs = said_in(&response, "content-crs").map(|v| v.trim().trim_matches(['<', '>']).to_owned());
        let retry_after = said_in(&response, "retry-after").and_then(|v| retry_after(&v, chrono::Utc::now()));
        let reached = self.reached(&response);
        let length = response.body().content_length();
        let body = response.body_mut().with_config();
        let from = body.limit(if most.is_some() { u64::MAX } else { MAX_BODY }).reader();
        let mut listening = Listening { from: Rationed { from, allowance }, heard: Instant::now() };
        let mut body = Vec::new();
        let read = listening.by_ref().take(most.unwrap_or(u64::MAX)).read_to_end(&mut body);
        read.map_err(|e| self.cleaned(Error { silence: listening.heard.elapsed(), ..Error::unanswered(&reached, e) }))?;
        if body.len() <= LARGEST_FIREWALL_PAGE && is_firewall_page(&String::from_utf8_lossy(&body)) {
            return Err(self.left_alone(&asked, self.refused(status, &reached, &decode_text(body))));
        }
        let answer = Fetched { status, content_type, content_crs, body, url: reached, retry_after };
        if let Some(url) = preview.filter(|_| most == Some(answer.body.len() as u64)) {
            draft_copy::finish_table(self, url, &answer, &mut listening, length).map_err(|error| error.to_string())?;
        }
        Ok(answer)
    }

    fn ask(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response, Error> {
        self.call(url, Asking::Service, |up_to, at| headers.iter().fold(default_agent(up_to).get(at).header("Accept-Language", "nl,en"), |r, (name, value)| r.header(*name, *value)))
    }

    pub fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Fetched, Error> {
        draft_copy::answer(self, url, headers, None, || self.read(self.ask(url, headers)?, None))
    }

    pub fn get_within(&self, url: &str, headers: &[(&str, &str)], allowance: &AtomicU64) -> Result<Fetched, Error> {
        self.read_within(self.ask(url, headers)?, None, Some(allowance), None)
    }

    pub fn post_form(&self, url: &str, form: &[(&str, String)]) -> Result<Fetched, Error> {
        let response = self.follow(url, Asking::ServiceByPost, |up_to, at, key| {
            carrying(default_agent(up_to).post(at).header("Accept-Language", "nl,en"), key).send_form(form.iter().map(|(name, value)| (*name, value.as_str())))
        })?;
        self.read(response, None)
    }

    pub fn post_query(&self, url: &str, headers: &[(&str, &str)]) -> Result<Fetched, Error> {
        let (address, query) = url.split_once('?').unwrap_or((url, ""));
        let response = self.follow(address, Asking::ServiceByPost, |up_to, at, key| {
            let request = default_agent(up_to).post(at).header("Accept-Language", "nl,en").header("Content-Type", "application/x-www-form-urlencoded");
            carrying(headers.iter().fold(request, |r, (name, value)| r.header(*name, *value)), key).send(query)
        })?;
        self.read(response, None)
    }

    pub fn get_start(&self, url: &str, headers: &[(&str, &str)], most: u64) -> Result<Fetched, Error> {
        draft_copy::answer(self, url, headers, Some(most), || {
            let response = self.call(url, Asking::Service, |up_to, at| {
                let request = headers.iter().fold(default_agent(up_to).get(at).header("Accept-Language", "nl,en"), |r, (name, value)| r.header(*name, *value));
                request.config().timeout_global(Some(FIRST_LOOK_LIMIT)).timeout_connect(Some(CONNECT_LIMIT)).build()
            })?;
            self.read_within(response, Some(most), None, Some(url))
        })
    }

    pub fn get_text(&self, url: &str) -> Result<String, Error> {
        self.get(url, &[]).map(|f| decode_text(f.body))
    }

    pub fn get_json(&self, url: &str) -> Result<serde_json::Value, Error> {
        let text = self.get_text(url)?;
        serde_json::from_str(&text).map_err(|e| self.cleaned(service_error(&text).map_or_else(|| Error::unanswered(url, format_args!("{} ({e})", crate::lang::tr("ongeldige JSON", "invalid JSON"))), Error::from)))
    }

    pub fn get_image(&self, url: &str) -> Result<Vec<u8>, Error> {
        let f = self.get(url, &[])?;
        if f.content_type.starts_with("image/") {
            return Ok(f.body);
        }
        let said = service_error(&String::from_utf8_lossy(&f.body)).unwrap_or_else(|| crate::lang::tr_format!("server gaf geen afbeelding terug ({})", "the server returned no image ({})", if f.content_type.is_empty() { crate::lang::tr("onbekend type", "unknown type") } else { &f.content_type }));
        Err(self.cleaned(said.into()))
    }

    pub fn standing(&self, url: &str) -> Result<Standing, Error> {
        let headers_only = self.call(url, Asking::AboutFile, |up_to, at| default_agent(up_to).head(at).header("Accept-Encoding", "identity"));
        if let Some(told) = headers_only.ok().map(|response| self.told_by(&response)).filter(|told| told.size.is_some_and(|size| size > 0)) {
            return Ok(told);
        }
        self.standing_by_its_first_byte(url)
    }

    pub fn standing_by_its_first_byte(&self, url: &str) -> Result<Standing, Error> {
        self.call(url, Asking::File, |up_to, at| default_agent(up_to).get(at).header("Range", "bytes=0-0").header("Accept-Encoding", "identity")).map(|response| self.told_by(&response))
    }

    fn told_by(&self, response: &Response) -> Standing {
        Standing { address: self.reached(response), ..Standing::told_by(response) }
    }

    pub fn parts(&self, url: &str, spans: &[std::ops::Range<u64>], of: &Standing, wanted: &dyn Fn() -> bool) -> Result<Ranged, Error> {
        use std::io::Read;
        const HEAD_OF_A_PIECE: u64 = 1024;
        let range = format!("bytes={}", spans.iter().map(|s| format!("{}-{}", s.start, s.end - 1)).collect::<Vec<_>>().join(","));
        let answer = self.call(url, Asking::File, |up_to, at| {
            let request = default_agent(up_to).get(at).header("Range", &range).header("Accept-Encoding", "identity");
            match of.if_range() {
                Some(version) => request.header("If-Range", version),
                None => request,
            }
        });
        let mut response = match answer {
            Err(error) if spans.len() == 1 && error.status == Some(416) => return Ok(Ranged::Renewed),
            Err(error) if spans.len() > 1 && !error.is_refused() && matches!(error.status, Some(400 | 413 | 414 | 416 | 431 | 501)) => return Ok(Ranged::OnlyWhole),
            answer => answer?,
        };
        let whole = response.status().as_u16() == 200;
        let told = Standing::told_by(&response);
        let several = said_in(&response, "content-type").is_some_and(|t| t.to_ascii_lowercase().starts_with("multipart/byteranges"));
        let same = Standing { size: told.size.filter(|_| !several), ..told }.is_same_as(of);
        if whole && !same && said_in(&response, "content-type").is_some_and(|t| t.to_ascii_lowercase().starts_with("text/html")) {
            self.read(response, Some(LARGEST_FIREWALL_PAGE as u64))?;
            return Err(self.cleaned(Error::from(format!("{} · {}", host_of(url), tr("de server stuurde een webpagina in plaats van gegevens", "the server sent a web page instead of data")))));
        }
        if !same {
            return Ok(Ranged::Renewed);
        }
        if whole {
            return Ok(Ranged::OnlyWhole);
        }
        let one = said_in(&response, "content-range").as_deref().and_then(first_byte).filter(|_| !several);
        let most = spans.iter().map(|s| s.end - s.start + HEAD_OF_A_PIECE).sum::<u64>();
        if one.is_some_and(|(_, length)| length > most) {
            return Ok(Ranged::OnlyWhole);
        }
        let mut listening = Listening { from: response.body_mut().with_config().limit(u64::MAX).reader().take(most), heard: Instant::now() };
        let (mut body, mut buffer) = (Vec::new(), vec![0u8; 1 << 16]);
        loop {
            if !wanted() {
                return Err("cancelled".into());
            }
            match listening.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buffer[..n]),
                Err(e) => return Err(self.cleaned(Error { silence: listening.heard.elapsed(), ..Error::unanswered(url, e) })),
            }
        }
        let given = match one {
            Some((start, length)) => (body.len() as u64 == length).then(|| vec![(start, body)]),
            None => pieces_apart(&body),
        };
        given.map(Ranged::Given).ok_or_else(|| self.cleaned(Error::unanswered(url, tr("minder ontvangen dan gevraagd", "received less than asked"))))
    }

    pub fn get_range(&self, url: &str, start: u64, end: u64) -> Result<Vec<u8>, Error> {
        let range = format!("bytes={start}-{end}");
        let once = || self.read(self.call(url, Asking::File, |up_to, at| unless_silent(default_agent(up_to).get(at).header("Range", &range)))?, None).map(|f| f.body);
        let mut answer = once();
        for attempt in 1..3 {
            if answer.as_ref().map_or_else(|error| error.is_refused() || error.retry_after.is_some() || (attempt > 1 && error.fell_silent()), |_| true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500 * attempt));
            answer = once();
        }
        answer.map_err(|error| self.cleaned(error.or_silence_of(url)))
    }

    pub fn content_length(&self, url: &str) -> Result<u64, Error> {
        if let Some(size) = draft_copy::size(url) {
            return Ok(size);
        }
        let response = self.call(url, Asking::AboutFile, |up_to, at| unless_silent(default_agent(up_to).head(at))).map_err(|error| self.cleaned(error.or_silence_of(url)))?;
        said_in(&response, "content-length").and_then(|v| v.parse().ok()).ok_or_else(|| self.cleaned(Error::unanswered(url, crate::lang::tr("geen bestandsgrootte", "no file size"))))
    }

    pub fn download_to(&self, url: &str, headers: &[(&str, &str)], to: &std::path::Path, most: Option<u64>, cancelled: &dyn Fn(u64, Option<u64>) -> bool, wanted: &dyn Fn(u64) -> bool) -> Result<Downloaded, Error> {
        use std::io::{Read, Write};
        const RESUMES: usize = 5;
        const ASKED_PER_UNTOLD: u64 = 101_000_000;
        let asked = |range: Option<String>| {
            self.call(url, Asking::File, |up_to, at| {
                let request = headers.iter().fold(download_agent(up_to).get(at).header("Accept-Encoding", "identity"), |r, (name, value)| r.header(*name, *value));
                match &range {
                    Some(range) => request.header("Range", range),
                    None => request,
                }
            })
        };
        if let Some(got) = draft_copy::download(self, url, to)? {
            return Ok(got);
        }
        let mut resp = asked(None)?;
        let status = resp.status().as_u16();
        let mut got = Downloaded {
            unchanged: status == 304,
            held_back: None,
            from: self.reached(&resp),
            size: 0,
            etag: said_in(&resp, "etag"),
            modified: said_in(&resp, "last-modified"),
            content_type: said_in(&resp, "content-type").unwrap_or_default().to_ascii_lowercase(),
        };
        if got.unchanged {
            return Ok(got);
        }
        let total = resp.body().content_length();
        let mut told_at = match total {
            Some(_) => u64::MAX,
            None => ASKED_PER_UNTOLD,
        };
        got.held_back = total.filter(|size| !wanted(*size));
        if got.held_back.is_some() {
            return Ok(got);
        }
        let resumable = said_in(&resp, "accept-ranges").is_some_and(|r| r.contains("bytes")) && said_in(&resp, "content-encoding").is_none_or(|e| e == "identity");
        let mut file = std::io::BufWriter::new(std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?);
        let mut buffer = vec![0u8; 1 << 16];
        let mut resumes = 0;
        loop {
            let mut reader = resp.body_mut().with_config().limit(u64::MAX).reader();
            let broke = loop {
                if cancelled(got.size, total) {
                    return Err("cancelled".into());
                }
                match reader.read(&mut buffer) {
                    Ok(0) => break None,
                    Ok(n) => {
                        file.write_all(&buffer[..n]).map_err(|e| format!("{}: {e}", to.display()))?;
                        got.size += n as u64;
                        if got.size >= told_at {
                            told_at += ASKED_PER_UNTOLD;
                            if !wanted(got.size) {
                                got.held_back = Some(got.size);
                                return Ok(got);
                            }
                        }
                        if most.is_some_and(|most| got.size > most) {
                            return Err(self.cleaned(Error::from(format!("{url} · {}", tr("dit bestand is groter dan we ongevraagd binnenhalen. Download het zelf en open het als eigen bestand.", "this file is larger than we download unasked. Download it yourself and open it as a file of your own.")))));
                        }
                    }
                    Err(e) => break Some(self.cleaned(Error::unanswered(url, e))),
                }
            };
            let Some(error) = broke else { break };
            if !resumable || resumes == RESUMES || got.size == 0 {
                return Err(error);
            }
            resumes += 1;
            resp = match asked(Some(format!("bytes={}-", got.size))) {
                Err(refusal) if !refusal.is_refused() => return Err(error),
                answer => answer?,
            };
            let continues = said_in(&resp, "content-range").is_some_and(|r| r.starts_with(&format!("bytes {}-", got.size)));
            let same = said_in(&resp, "etag") == got.etag && said_in(&resp, "last-modified") == got.modified;
            if resp.status().as_u16() != 206 || !continues || !same {
                return Err(error);
            }
        }
        file.flush().map_err(|e| format!("{}: {e}", to.display()))?;
        draft_copy::remember(self, url, to, &got);
        Ok(got)
    }
}

pub(super) fn get(url: &str) -> Result<Fetched, Error> {
    Caller::ANONYMOUS.get(url, &[])
}

pub(super) fn get_text(url: &str) -> Result<String, Error> {
    Caller::ANONYMOUS.get_text(url)
}

pub(super) fn get_json(url: &str) -> Result<serde_json::Value, Error> {
    Caller::ANONYMOUS.get_json(url)
}

pub(super) fn get_image(url: &str) -> Result<Vec<u8>, Error> {
    Caller::ANONYMOUS.get_image(url)
}

pub(super) fn content_length(url: &str) -> Result<u64, Error> {
    Caller::ANONYMOUS.content_length(url)
}

const SHORTEST_SIGNATURE: usize = 12;

fn signing_pairs(query: &str) -> impl Iterator<Item = (&str, &str)> {
    let signs = |name: &str| {
        let name = name.to_ascii_lowercase();
        ["signature", "credential", "token", "hmac"].iter().any(|word| name.contains(word)) || matches!(name.as_str(), "sig" | "auth" | "auth_key" | "authkey" | "hash" | "jwt" | "md5" | "ticket" | "verify" | "policy" | "key-pair-id" | "hdnea" | "hdnts" | "awsaccesskeyid" | "googleaccessid")
    };
    query.split('&').filter_map(|pair| pair.split_once('=')).filter(move |(name, _)| signs(name))
}

pub fn is_signed(url: &str) -> bool {
    url.split_once('?').is_some_and(|(_, query)| signing_pairs(query).any(|(_, value)| value.len() >= SHORTEST_SIGNATURE))
}

pub(crate) fn names_a_login(url: &str) -> bool {
    let raw_authority = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
    let authority = decode_url_component(raw_authority).unwrap_or_default();
    if raw_authority.contains('@') || authority.contains('@') {
        return true;
    }
    let host = authority.split(':').next().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    let Some((_, query)) = url.split_once('?') else { return false };
    query.split(['&', ';']).any(|parameter| is_a_login(parameter.split('=').next().unwrap_or(""), &host))
}

fn is_a_login(parameter: &str, host: &str) -> bool {
    let Some(decoded) = decode_url_component(parameter) else { return false };
    let in_domain = |domain: &str| host == domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.'));
    let key: String = decoded.chars().filter(|&c| !matches!(c, '_' | '-')).map(|c| c.to_ascii_lowercase()).collect();
    matches!(key.as_str(), "user" | "username" | "password" | "passwd" | "pwd" | "auth" | "authcfg" | "authorization"
        | "authkey" | "appcode" | "jwt" | "sessionid" | "jsessionid" | "phpsessid" | "asp.netsessionid"
        | "accesskey" | "rapidapikey" | "xrapidapikey" | "oauthtoken" | "oauthtokensecret" | "oauthsignature"
        | "token" | "accesstoken" | "refreshtoken" | "idtoken" | "apikey" | "xapikey" | "subscriptionkey" | "secret" | "clientsecret"
        | "signature" | "sig" | "awsaccesskeyid" | "xamzcredential" | "xamzsecuritytoken" | "xamzsignature" | "xgoogcredential" | "xgoogsignature")
        || (key == "key" && host != "taginfo.openstreetmap.org") || (key == "appid" && in_domain("openweathermap.org"))
}

pub(crate) fn without(url: &str, parameter: &str) -> String {
    let Some((path, query)) = url.split_once('?') else { return url.to_owned() };
    let kept = query.split('&').filter(|pair| !pair.split('=').next().unwrap_or("").eq_ignore_ascii_case(parameter)).collect::<Vec<_>>();
    format!("{path}?{}", kept.join("&"))
}

pub(crate) fn lets_somebody_in(url: &str) -> bool {
    names_a_login(url) || is_signed(url)
}

fn decode_url_component(value: &str) -> Option<String> {
    let mut bytes = value.bytes();
    let mut out = Vec::with_capacity(value.len());
    while let Some(b) = bytes.next() {
        let b = if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else { b };
        out.push(b);
    }
    String::from_utf8(out).ok()
}

pub fn without_the_signature(url: &str) -> String {
    const HOW_LONG_AZURE_LETS_IN: [&str; 4] = ["se", "st", "ske", "skt"];
    let Some((path, query)) = url.split_once('?') else { return url.to_owned() };
    let signing: BTreeSet<&str> = signing_pairs(query).map(|(name, _)| name).collect();
    let lasts = |pair: &&str| {
        let name = pair.split('=').next().unwrap_or(pair);
        let plain = name.to_ascii_lowercase();
        !signing.contains(name) && !["x-amz-", "x-goog-"].iter().any(|start| plain.starts_with(start)) && plain != "expires" && !(signing.contains("sig") && HOW_LONG_AZURE_LETS_IN.contains(&plain.as_str()))
    };
    let kept = query.split('&').filter(lasts).collect::<Vec<_>>().join("&");
    if kept.is_empty() { path.to_owned() } else { format!("{path}?{kept}") }
}

pub fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(())?;
    Some(format!("{}://{}:{}", url.scheme(), url.host_str()?, url.port_or_known_default()?))
}

pub fn joined(base: &str, link: &str) -> Option<String> {
    let mut to = url::Url::parse(base).ok()?.join(link).ok()?;
    to.set_fragment(None);
    Some(to.into())
}

pub fn download(url: &str, wanted: &dyn Fn(u64, Option<u64>) -> bool) -> Result<Vec<u8>, String> {
    static AGENTS: [OnceLock<Agent>; 3] = [const { OnceLock::new() }; 3];
    let agent = |up_to: Nearness| AGENTS[up_to as usize].get_or_init(|| {
        agent_that_reaches(
            up_to,
            Agent::config_builder()
                .timeout_connect(Some(CONNECT_LIMIT))
                .timeout_recv_response(Some(DOWNLOAD_IDLE_LIMIT))
                .timeout_per_read(Some(DOWNLOAD_IDLE_LIMIT))
                .user_agent(USER_AGENT)
                .http_status_as_error(false)
                .build(),
        )
    });
    let mut resp = Caller::ANONYMOUS.call(url, Asking::File, |up_to, at| agent(up_to).get(at))?;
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
            return Err(format!("{}: {}", host_of(url), tr("niet meer nodig", "no longer needed")));
        }
    }
}

pub fn decode_text(body: Vec<u8>) -> String {
    match String::from_utf8(body) {
        Ok(s) => s.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(s),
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
    let mut resp = agent(Nearness::ThisComputer, timeout_s).post(url).config().max_redirects(0).build().send_form(form.iter().copied()).map_err(transport)?;
    let status = resp.status().as_u16();
    let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| retry_after(v, chrono::Utc::now()));
    if !(200..300).contains(&status) {
        return Ok(Answer { status, retry_after, body: Vec::new() });
    }
    let body = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(transport)?;
    Ok(Answer { status, retry_after, body })
}

pub fn post_json(url: &str, body: &serde_json::Value, timeout_s: u64) -> Result<Fetched, Error> {
    let answer = Caller::ANONYMOUS.follow(url, Asking::ServiceByPost, |up_to, at, key| {
        carrying(agent(up_to, timeout_s).post(at).header("Content-Type", "application/json").header("Accept-Language", "nl,en"), key).send(body.to_string())
    })?;
    Caller::ANONYMOUS.read(answer, None)
}

const LARGEST_FIREWALL_PAGE: usize = 1 << 16;

fn is_firewall_page(text: &str) -> bool {
    const SAID: [&str; 6] = ["url was rejected", "request blocked", "too many requests", "web page blocked", "you have been blocked", "incapsula incident"];
    const LONGEST: usize = 1500;
    const OPENING: usize = 240;
    super::web::is_page(text) && {
        let shown = without_tags(text).to_ascii_lowercase();
        let opening: String = shown.chars().take(OPENING).collect();
        shown.chars().count() <= LONGEST && SAID.iter().any(|said| opening.contains(said))
    }
}

fn without_tags(html: &str) -> String {
    let mut words = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        words.push_str(&rest[..open]);
        words.push(' ');
        let tag = &rest[open..];
        let lower: String = tag.chars().take(8).collect::<String>().to_ascii_lowercase();
        let end = ["<style", "<script"].iter().find(|t| lower.starts_with(*t)).map_or(">", |t| if *t == "<style" { "</style>" } else { "</script>" });
        let close = if end == ">" { tag.find('>') } else { tag.as_bytes().windows(end.len()).position(|s| s.eq_ignore_ascii_case(end.as_bytes())) };
        rest = close.map_or("", |i| &tag[i + end.len()..]);
    }
    words.push_str(rest);
    let decoded: String = words.split_inclusive(';').map(|piece| quick_xml::escape::unescape(piece).unwrap_or_else(|_| piece.into())).collect();
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn page_text(text: &str) -> String {
    people::start_of(&without_tags(text), 160)
}

pub fn service_error(text: &str) -> Option<String> {
    if text.trim_start().starts_with(['{', '[']) { return None }
    for tag in ["<ServiceException>", "<ServiceException ", ":ServiceException>", ":ServiceException ", ":ExceptionText>", "<ExceptionText>", ":rejectionReason>"] {
        let Some(open) = text.find(tag) else { continue };
        let Some(start) = text[open..].find('>').map(|i| open + i + 1) else { continue };
        let Some(end) = text[start..].find("</").map(|i| start + i) else { continue };
        let msg = text[start..end].replace("<![CDATA[", "").replace("]]>", "");
        let msg = msg.trim();
        if !msg.is_empty() {
            return Some(if super::web::is_page(msg) { page_text(msg) } else { people::without_contacts(msg) });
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

pub(crate) fn service_identity(url: &str) -> (String, Option<String>) {
    const EVERY_CALL: [&str; 12] = ["service", "version", "request", "typename", "typenames", "srsname", "bbox", "outputformat", "count", "maxfeatures", "startindex", "layers"];
    let (path, query) = url.trim().split_once('?').unwrap_or((url.trim(), ""));
    let address = path.split_once("://").map_or(path, |(_, address)| address);
    let (host, path) = address.split_once('/').unwrap_or((address, ""));
    let host = host.rsplit('@').next().unwrap_or(host).to_lowercase();
    let code = |text: &str| crate::bridge::coded("", text, crate::bridge::CODE_LEN);
    let mut service = format!("{host}/{}", path.trim_end_matches('/'));
    let mut narrowed = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = name.to_ascii_lowercase();
        if name == "map" {
            service.push_str(&code(value));
        } else if !EVERY_CALL.contains(&name.as_str()) && !is_a_login(&name, &host) {
            narrowed.push(format!("{name}={value}"));
        }
    }
    narrowed.sort();
    (service, (!narrowed.is_empty()).then(|| code(&narrowed.join("&"))))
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
        let answered = |status| Error::answered(status, "https://tiles.example/1/2/3", "no");
        assert!(answered(404).is_missing() && answered(400).is_missing());
        for code in [401, 403, 407, 429] {
            assert!(answered(code).is_refused() && !answered(code).is_missing(), "{code}");
        }
        assert!(!answered(500).is_missing() && !answered(408).is_missing() && !Error::unanswered("https://tiles.example", "timeout").is_missing());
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

#[cfg(test)]
#[path = "../../tests/support/weekly.rs"]
mod weekly;
