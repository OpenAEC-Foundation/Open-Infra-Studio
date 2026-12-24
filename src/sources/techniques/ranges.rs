use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::Bytes;

use super::file;
use crate::gis::http::{self, Ranged, Standing};
use crate::lang::tr;
use crate::sources::fetch::{Fault, Server};

pub type Span = Range<u64>;

const WORTH_BRIDGING: u64 = 32 * 1024;
const WORTH_BRIDGING_IN_ONE_REQUEST: u64 = 512;
const LARGEST_PIECE: u64 = 4 * 1024 * 1024;
const MOST_PIECES_AT_ONCE: usize = 100;
const KEPT_IN_MEMORY: usize = 64 * 1024 * 1024;
const PACK: &str = "pieces";

static ONE_PIECE_AT_A_TIME: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub fn joined_up(mut spans: Vec<Span>, bridge: u64) -> Vec<Span> {
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for span in spans {
        match out.last_mut() {
            Some(last) if span.start <= last.end + bridge => last.end = last.end.max(span.end),
            _ => out.push(span),
        }
    }
    out
}

pub fn total(spans: &[Span]) -> u64 {
    spans.iter().map(|s| s.end - s.start).sum()
}

struct Held {
    pack: Arc<PathBuf>,
    at: usize,
    bytes: Option<Bytes>,
}

pub struct Pieces {
    folder: PathBuf,
    pub size: u64,
    held: Mutex<BTreeMap<(u64, u64), Held>>,
    used: Mutex<Vec<Span>>,
}

fn contents(pack: &Path) -> Option<(usize, Vec<(u64, u64)>)> {
    let mut head = String::new();
    std::io::BufReader::new(std::fs::File::open(pack).ok()?).read_line(&mut head).ok()?;
    Some((head.len(), serde_json::from_str(&head).ok()?))
}

fn placed(head: usize, keys: Vec<(u64, u64)>) -> impl Iterator<Item = ((u64, u64), usize)> {
    keys.into_iter().scan(head, |at, key| {
        let here = *at;
        *at += (key.1 - key.0) as usize;
        Some((key, here))
    })
}

impl Pieces {
    fn new(folder: PathBuf, size: u64) -> Pieces {
        let mut held = BTreeMap::new();
        for path in std::fs::read_dir(&folder).into_iter().flatten().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == PACK)) {
            let Some((head, keys)) = contents(&path) else { continue };
            let pack = Arc::new(path);
            held.extend(placed(head, keys).map(|(key, at)| (key, Held { pack: pack.clone(), at, bytes: None })));
        }
        Pieces { folder, size, held: Mutex::new(held), used: Mutex::default() }
    }

    fn loaded(&self, key: (u64, u64)) -> Option<Bytes> {
        let mut held = self.held.lock().unwrap();
        let wanted = held.get(&key)?;
        if let Some(bytes) = &wanted.bytes {
            return Some(bytes.clone());
        }
        let pack = wanted.pack.clone();
        let whole = Bytes::from(std::fs::read(pack.as_path()).unwrap_or_default());
        held.retain(|(start, end), piece| {
            if piece.pack != pack || piece.bytes.is_some() {
                return true;
            }
            let to = piece.at + (end - start) as usize;
            piece.bytes = (to <= whole.len()).then(|| whole.slice(piece.at..to));
            piece.bytes.is_some()
        });
        held.get(&key)?.bytes.clone()
    }

    fn holding(&self, start: u64) -> Option<(u64, u64)> {
        self.held.lock().unwrap().range(..=(start, u64::MAX)).map(|(key, _)| *key).filter(|(_, end)| start < *end).max_by_key(|(_, end)| *end)
    }

    fn holds(&self, span: &Span) -> bool {
        self.holding(span.start).is_some_and(|(_, end)| end >= span.end)
    }

    pub fn from(&self, start: u64) -> Option<Bytes> {
        loop {
            let key = self.holding(start)?;
            if let Some(bytes) = self.loaded(key) {
                return Some(bytes.slice((start - key.0) as usize..));
            }
        }
    }

    pub fn cut(&self, span: Span) -> Option<Bytes> {
        let length = (span.end - span.start) as usize;
        let bytes = self.from(span.start).filter(|b| b.len() >= length)?.slice(..length);
        self.use_up(span);
        Some(bytes)
    }

    pub fn use_up(&self, span: Span) {
        self.used.lock().unwrap().push(span);
    }

    fn keep(&self, pieces: Vec<(Span, Bytes)>) {
        if pieces.is_empty() {
            return;
        }
        let keys: Vec<(u64, u64)> = pieces.iter().map(|(span, _)| (span.start, span.end)).collect();
        let head = format!("{}\n", serde_json::json!(keys));
        let pack = self.folder.join(format!("{}.{PACK}", uuid::Uuid::new_v4()));
        let partial = pack.with_extension("part");
        let written = std::fs::File::create(&partial).and_then(|mut file| {
            use std::io::Write;
            file.write_all(head.as_bytes())?;
            pieces.iter().try_for_each(|(_, bytes)| file.write_all(bytes))
        });
        let _ = written.and_then(|()| std::fs::rename(&partial, &pack));
        let pack = Arc::new(pack);
        let arrived = placed(head.len(), keys).zip(pieces).map(|((key, at), (_, bytes))| (key, Held { pack: pack.clone(), at, bytes: Some(bytes) }));
        self.held.lock().unwrap().extend(arrived);
    }

    pub fn used(&self) -> Vec<Span> {
        self.used.lock().unwrap().clone()
    }

    pub fn make_room(&self) {
        let mut held = self.held.lock().unwrap();
        if held.values().filter_map(|piece| piece.bytes.as_ref()).map(Bytes::len).sum::<usize>() > KEPT_IN_MEMORY {
            held.values_mut().for_each(|piece| piece.bytes = None);
        }
    }
}

struct Arriving {
    span: Span,
    bytes: Vec<u8>,
    left: u64,
}

impl Arriving {
    fn take(&mut self, part: &Span, bytes: &[u8]) {
        let at = (part.start - self.span.start) as usize;
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
        self.left -= bytes.len() as u64;
    }
}

pub struct Distant<'a> {
    pub server: &'a Server<'a>,
    pub url: String,
    pub size: u64,
    standing: Standing,
    one_piece_at_a_time: Cell<bool>,
}

pub struct Remote<'a> {
    pub file: Distant<'a>,
    pub pieces: Arc<Pieces>,
}

fn in_requests(spans: &[Span], most: usize) -> Vec<Vec<Span>> {
    let mut out: Vec<Vec<Span>> = Vec::new();
    for span in spans {
        for start in (span.start..span.end).step_by(LARGEST_PIECE as usize) {
            let piece = start..(start + LARGEST_PIECE).min(span.end);
            match out.last_mut() {
                Some(together) if together.len() < most && total(together) + piece.end - piece.start <= LARGEST_PIECE => together.push(piece),
                _ => out.push(vec![piece]),
            }
        }
    }
    out
}

impl<'a> Distant<'a> {
    pub fn new(server: &'a Server<'a>, url: &str, standing: Standing) -> Result<Distant<'a>, Fault> {
        let size = standing.size.ok_or_else(|| Fault::Failed(format!("{url} · {}", tr("de server zegt niet hoe groot dit bestand is", "the server does not say how large this file is"))))?;
        let one_piece_at_a_time = http::origin(url).is_some_and(|origin| ONE_PIECE_AT_A_TIME.lock().unwrap().contains(&origin));
        Ok(Distant { server, url: url.to_owned(), size, standing, one_piece_at_a_time: Cell::new(one_piece_at_a_time) })
    }

    fn ask_apart(&self, spans: Vec<Span>) -> Vec<Vec<Span>> {
        self.one_piece_at_a_time.set(true);
        ONE_PIECE_AT_A_TIME.lock().unwrap().extend(http::origin(&self.url));
        spans.into_iter().map(|span| vec![span]).collect()
    }

    fn fetched(&self, spans: Vec<Span>) -> (Vec<Arriving>, Result<(), Fault>) {
        let most = if self.one_piece_at_a_time.get() { 1 } else { MOST_PIECES_AT_ONCE };
        let asked = in_requests(&spans, most);
        let mut arriving: Vec<Arriving> = spans.into_iter().map(|span| Arriving { bytes: vec![0; (span.end - span.start) as usize], left: span.end - span.start, span }).collect();
        let answered = self.server.parts(&self.url, &self.standing, asked, |asked, given| match given {
            Ranged::Renewed => Err(self.renewed()),
            Ranged::OnlyWhole if asked.len() > 1 => Ok(self.ask_apart(asked)),
            Ranged::OnlyWhole => Err(Fault::OnlyWhole(format!("{} · {}", file::file_name(&self.url), tr("deze server geeft alleen het hele bestand, geen delen", "this server gives only the whole file, not parts of it")))),
            Ranged::Given(pieces) => {
                let has = |span: &Span| pieces.iter().any(|(start, bytes)| *start <= span.start && start + bytes.len() as u64 >= span.end);
                let (came, left_out): (Vec<Span>, Vec<Span>) = asked.into_iter().partition(has);
                if came.is_empty() {
                    return Err(Fault::Failed(format!("{} · {}", file::file_name(&self.url), tr("de server stuurde een ander stuk van het bestand dan gevraagd", "the server sent another part of the file than was asked"))));
                }
                for span in came {
                    let to = arriving.partition_point(|a| a.span.end <= span.start);
                    if let Some((start, bytes)) = pieces.iter().find(|(start, bytes)| *start <= span.start && start + bytes.len() as u64 >= span.end) {
                        arriving[to].take(&span, &bytes[(span.start - start) as usize..(span.end - start) as usize]);
                    }
                }
                Ok(if left_out.is_empty() { Vec::new() } else { self.ask_apart(left_out) })
            }
        });
        (arriving, answered)
    }

    pub fn renewed(&self) -> Fault {
        Fault::Renewed(format!("{} · {}", file::file_name(&self.url), tr("de leverancier vernieuwde dit bestand terwijl het gelezen werd; er is niets van twee versies door elkaar gebruikt. Vraag het opnieuw.", "the supplier renewed this file while it was being read; nothing of two versions was mixed. Ask again.")))
    }

    pub fn read(&self, span: Span) -> Result<Vec<u8>, Fault> {
        let (arrived, answered) = self.fetched(vec![span]);
        answered.map(|()| arrived.into_iter().flat_map(|a| a.bytes).collect())
    }
}

impl<'a> Remote<'a> {
    pub fn open(server: &'a Server<'a>, url: &str, kept: &Path) -> Result<Remote<'a>, Fault> {
        Remote::open_as(server, url, kept, server.standing(url)?)
    }

    pub fn open_as(server: &'a Server<'a>, url: &str, kept: &Path, standing: Standing) -> Result<Remote<'a>, Fault> {
        let file = Distant::new(server, url, standing)?;
        let (size, standing) = (file.size, &file.standing);
        let folder = kept.join(file::short(url));
        let stamp = format!("{size} {}", standing.etag.as_ref().or(standing.modified.as_ref()).map_or("", String::as_str));
        let kept_stamp = folder.join("stamp");
        if !standing.names_a_version() || std::fs::read_to_string(&kept_stamp).ok().as_ref() != Some(&stamp) {
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&kept_stamp, &stamp)).map_err(|e| e.to_string())?;
        }
        Ok(Remote { file, pieces: Arc::new(Pieces::new(folder, size)) })
    }

    pub fn names_a_version(&self) -> bool {
        self.file.standing.names_a_version()
    }

    pub fn missing(&self, spans: &[Span]) -> Vec<Span> {
        let bridge = if self.file.one_piece_at_a_time.get() { WORTH_BRIDGING } else { WORTH_BRIDGING_IN_ONE_REQUEST };
        joined_up(spans.iter().filter(|s| !self.pieces.holds(s)).cloned().collect(), bridge)
    }

    pub fn get(&self, spans: &[Span]) -> Result<(), Fault> {
        let missing = self.missing(spans);
        if missing.is_empty() {
            return Ok(());
        }
        let (arriving, answered) = self.file.fetched(missing);
        if !matches!(answered, Err(Fault::Renewed(_))) {
            self.pieces.keep(arriving.into_iter().filter(|a| a.left == 0).map(|a| (a.span, a.bytes.into())).collect());
        }
        answered
    }

    pub fn is_still_the_same(&self, start: Span) -> Result<bool, Fault> {
        let held = self.pieces.cut(start.clone());
        let (arrived, answered) = self.file.fetched(vec![start]);
        answered?;
        Ok(arrived.first().map(|a| a.bytes.as_slice()) == held.as_deref())
    }
}
