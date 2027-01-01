use std::cell::{Cell, RefCell};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use zip::result::ZipError;
use zip::ZipArchive;

use super::file::{self, Copy};
use super::ranges::Distant;
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Fault, Server};

const SOONER_WHOLE: u64 = 8 << 20;
const DIRECTORY: u64 = 128 << 10;
const END_OF_THE_DIRECTORY: &[u8] = b"PK\x05\x06";
const FIRST_LOOK: u64 = 16 << 10;
const ONE_REQUEST: u64 = 4 << 20;
const LOOKS_AT_A_DIRECTORY: u32 = 32;
const LARGEST: u64 = 16 << 30;
const LARGE: u64 = 1 << 30;
const FULLEST: u64 = 200;
const NAMED: usize = 30;
const LONGEST_TEXT: u64 = 256 << 10;
const KEPT: &str = "kept.json";

trait Place: Read + Seek {}

impl<T: Read + Seek> Place for T {}

struct Reach {
    end: Cell<u64>,
    looks: Cell<Option<u32>>,
    fault: RefCell<Option<Fault>>,
}

struct Remote<'a> {
    file: Distant<'a>,
    at: u64,
    from: u64,
    held: Vec<u8>,
    reach: Rc<Reach>,
}

impl Remote<'_> {
    fn load(&mut self) -> Result<(), Fault> {
        if let Some(looks) = self.reach.looks.get() {
            self.reach.looks.set(Some(looks.checked_sub(1).ok_or_else(|| Fault::Failed(damaged()))?));
        }
        let goes_on = !self.held.is_empty() && self.at == self.from + self.held.len() as u64;
        let tail = self.file.size.saturating_sub(DIRECTORY);
        let (from, to) = match self.at {
            at if at >= tail => (tail, self.file.size),
            at => (at, (at + if goes_on { ONE_REQUEST } else { FIRST_LOOK }).min(self.reach.end.get().max(at + 1))),
        };
        self.held = self.file.read(from..to)?;
        self.from = from;
        Ok(())
    }
}

impl Read for Remote<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.file.size || into.is_empty() {
            return Ok(0);
        }
        if self.at < self.from || self.at >= self.from + self.held.len() as u64 {
            self.load().map_err(|fault| {
                let says = fault.says();
                *self.reach.fault.borrow_mut() = Some(fault);
                std::io::Error::other(says)
            })?;
        }
        let here = &self.held[(self.at - self.from) as usize..];
        let n = here.len().min(into.len());
        into[..n].copy_from_slice(&here[..n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Remote<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.file.size.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        };
        self.at = at.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

fn damaged() -> String {
    tr("de zip is beschadigd of niet compleet", "the zip is damaged or not complete").to_owned()
}

fn outside(name: &str) -> bool {
    let mut depth = 0i32;
    let rooted = name.starts_with('/') || name.as_bytes().get(1) == Some(&b':') || name.contains('\0');
    rooted || name.split('/').any(|step| {
        depth += match step {
            "" | "." => 0,
            ".." => -1,
            _ => 1,
        };
        depth < 0
    })
}

fn too_full(size: u64, packed: u64) -> bool {
    size > LARGEST || (size > LARGE && size / packed.max(1) > FULLEST)
}

pub fn fits(wanted: &str, name: &str) -> bool {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let mut reached = vec![false; name.len() + 1];
    reached[0] = true;
    for sign in wanted.to_lowercase().chars() {
        let mut next = vec![false; reached.len()];
        if sign == '*' {
            let first = reached.iter().position(|r| *r).unwrap_or(reached.len());
            next[first..].fill(true);
        } else {
            for (i, c) in name.iter().enumerate() {
                next[i + 1] = (reached[i] && *c == sign) || (sign == '#' && c.is_ascii_digit() && (reached[i] || next[i]));
            }
        }
        reached = next;
    }
    reached[name.len()]
}

pub fn listed(names: &[&str]) -> String {
    let more = names.len().saturating_sub(NAMED);
    let shown = names.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    if more == 0 { shown } else { format!("{shown} … (+{more})") }
}

pub fn choose(wanted: &str, names: &[&str]) -> Result<Vec<usize>, String> {
    if let Some(exact) = names.iter().position(|name| *name == wanted) {
        return Ok(vec![exact]);
    }
    let found: Vec<usize> = (0..names.len()).filter(|i| fits(wanted, names[*i])).collect();
    let numbered = |i: &usize| file::pattern(&names[*i].to_lowercase());
    let of_one_row = wanted.contains('#') && found.iter().all(|i| numbered(i) == numbered(&found[0]));
    match found.len() {
        0 if names.len() == 1 => Err(format!("{wanted} · {} {}", tr("niet in dit bestand; het heet", "not in this file; it is called"), names[0])),
        0 => Err(format!("{wanted} · {} {}", tr("niet in dit bestand; het bevat", "not in this file; it holds"), listed(names))),
        1 => Ok(found),
        _ if of_one_row => Ok(found),
        n => {
            let fitting: Vec<&str> = found.iter().map(|i| names[*i]).collect();
            Err(format!("{wanted} · {n} {} {}", tr("bestanden passen hierop; noem er één:", "files fit this; name one:"), listed(&fitting)))
        }
    }
}

struct Zip<'a> {
    archive: ZipArchive<Box<dyn Place + 'a>>,
    name: String,
    reach: Rc<Reach>,
    far: bool,
    stamp: Option<String>,
    origin: Origin,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Origin {
    pub from: String,
    pub at: String,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Part {
    name: String,
    crc32: u32,
    size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Member {
    name: String,
    file: PathBuf,
    parts: Vec<Part>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Kept {
    stamp: Option<String>,
    origin: Origin,
    members: Vec<Member>,
}

impl Kept {
    fn read(folder: &Path) -> Option<Kept> {
        let kept: Kept = serde_json::from_slice(&std::fs::read(folder.join(KEPT)).ok()?).ok()?;
        kept.members.iter().all(|m| folder.join(&m.file).exists()).then_some(kept)
    }

    fn taken(self, folder: &Path, fresh: bool, said: String) -> Taken {
        let members = self.members.into_iter().map(|m| (m.name, folder.join(m.file))).collect();
        Taken { members, origin: self.origin, fresh, said }
    }
}

pub struct Taken {
    pub members: Vec<(String, PathBuf)>,
    pub origin: Origin,
    pub fresh: bool,
    pub said: String,
}

pub enum Source {
    Zip(Taken),
    Other(Copy),
}

impl<'a> Zip<'a> {
    fn open(place: Box<dyn Place + 'a>, name: String, reach: Rc<Reach>, far: bool, stamp: Option<String>, origin: Origin) -> Result<Zip<'a>, Fault> {
        let archive = ZipArchive::new(place).map_err(|e| wrong(&name, &reach, e))?;
        reach.looks.set(None);
        Ok(Zip { archive, name, reach, far, stamp, origin })
    }

    fn on_disk(path: &Path, name: String, origin: Origin) -> Result<Zip<'a>, Fault> {
        let place = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
        let reach = Reach { end: Cell::new(0), looks: Cell::new(None), fault: RefCell::default() };
        Zip::open(Box::new(place), name, Rc::new(reach), false, None, origin)
    }

    fn remote(server: &'a Server<'a>, url: &str) -> Result<Option<Zip<'a>>, Fault> {
        let about = match server.standing(url) {
            Err(Fault::Cancelled) => return Err(Fault::Cancelled),
            Err(_) => return Ok(None),
            Ok(about) => about,
        };
        let Some(size) = about.size.filter(|size| *size > SOONER_WHOLE && !file::is_kmz(&about.address, url)) else { return Ok(None) };
        let file = Distant::new(server, url, about.clone())?;
        match file.read(0..4) {
            Ok(head) if head == b"PK\x03\x04" => {}
            Err(Fault::Cancelled) => return Err(Fault::Cancelled),
            _ => return Ok(None),
        }
        let reach = Rc::new(Reach { end: Cell::new(size), looks: Cell::new(Some(LOOKS_AT_A_DIRECTORY)), fault: RefCell::default() });
        let mut remote = Remote { file, at: size - 1, from: 0, held: Vec::new(), reach: reach.clone() };
        remote.load()?;
        if !remote.held.windows(END_OF_THE_DIRECTORY.len()).any(|bytes| bytes == END_OF_THE_DIRECTORY) {
            return Err(format!("{} · {}", file::file_name(url), damaged()).into());
        }
        let stamp = about.etag.clone().or(about.modified.clone()).map(|version| format!("{size} {version}"));
        let from = about.address.split(['?', '#']).next().unwrap_or_default().to_owned();
        let origin = Origin { from, at: file::now(), etag: about.etag, modified: about.modified, size: 0 };
        Zip::open(Box::new(remote), file::file_name(url), reach, true, stamp, origin).map(Some)
    }

    fn names(&self) -> Vec<String> {
        (0..self.archive.len()).map(|i| self.archive.name_for_index(i).unwrap_or_default().replace('\\', "/")).collect()
    }

    fn part(&mut self, i: usize) -> Result<(Part, u64), Fault> {
        let entry = self.archive.by_index_raw(i).map_err(|e| wrong(&self.name, &self.reach, e))?;
        let name = entry.name().replace('\\', "/");
        let refused = match () {
            () if outside(&name) => Some(tr("deze naam wijst buiten de map van de zip; daarom lezen we het bestand niet", "this name points outside the folder of the zip, so we do not read the file")),
            () if entry.encrypted() => Some(tr("dit bestand is met een wachtwoord versleuteld", "this file is locked with a password")),
            () if too_full(entry.size(), entry.compressed_size()) => Some(tr("dit bestand wordt bij het uitpakken onwaarschijnlijk groot; daarom pakken we het niet uit", "this file becomes implausibly large when unpacked, so we do not unpack it")),
            () => None,
        };
        if let Some(refused) = refused {
            return Err(format!("{} · {name} · {refused}", self.name).into());
        }
        Ok((Part { name, crc32: entry.crc32(), size: entry.size() }, entry.data_start() + entry.compressed_size()))
    }

    fn write(&mut self, server: &Server, i: usize, to: &Path) -> Result<(), Fault> {
        let (part, end) = self.part(i)?;
        self.reach.end.set(end);
        let (reach, name) = (self.reach.clone(), &self.name);
        let mut entry = self.archive.by_index(i).map_err(|e| wrong(name, &reach, e))?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?);
        let mut buffer = vec![0u8; 1 << 16];
        let mut written = 0u64;
        loop {
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let n = entry.read(&mut buffer).map_err(|e| wrong(&format!("{name} · {}", part.name), &reach, ZipError::Io(e)))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > part.size {
                return Err(format!("{name} · {} · {}", part.name, tr("dit bestand is groter dan de zip zegt; daarom pakken we het niet uit", "this file is larger than the zip says, so we do not unpack it")).into());
            }
            out.write_all(&buffer[..n]).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        out.flush().map_err(|e| format!("{}: {e}", to.display()).into())
    }

    fn belonging(&self, names: &[String], i: usize) -> Result<Vec<(usize, String)>, Fault> {
        let Some((stem, _)) = names[i].rsplit_once('.').filter(|(_, ending)| ending.eq_ignore_ascii_case("shp")) else { return Ok(Vec::new()) };
        let beside: Vec<(usize, String)> = file::COMPANIONS.into_iter().filter_map(|ending| {
            let name = format!("{stem}.{ending}");
            names.iter().position(|n| *n == name).or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(&name))).map(|at| (at, ending.to_owned()))
        }).collect();
        if !beside.iter().any(|(_, ending)| ending == "dbf") {
            return Err(format!("{} · {stem}.dbf · {}", self.name, tr("zit niet in de zip, en zonder dit bestand is de shapefile niet te lezen", "is not in the zip, and the shapefile cannot be read without this file")).into());
        }
        Ok(beside)
    }

    fn texts(&mut self) -> String {
        let said: Vec<usize> = self.names().iter().enumerate().filter(|(_, n)| file::is_said(n)).map(|(i, _)| i).collect();
        said.into_iter().filter_map(|i| {
            let mut text = Vec::new();
            let entry = self.archive.by_index(i).ok().filter(|entry| entry.size() < LONGEST_TEXT)?;
            entry.take(LONGEST_TEXT).read_to_end(&mut text).ok()?;
            Some(http::decode_text(text))
        }).collect::<Vec<_>>().join("\n")
    }

    fn take(mut self, server: &Server, wanted: &str, readable: &dyn Fn(&str) -> bool, folder: &Path) -> Result<Taken, Fault> {
        let said = if self.stamp.is_none() { self.texts() } else { String::new() };
        let names = self.names();
        let offered: Vec<usize> = (0..names.len()).filter(|i| readable(&names[*i])).collect();
        if offered.is_empty() {
            let all: Vec<&str> = names.iter().map(String::as_str).filter(|n| !n.ends_with('/')).collect();
            return Err(format!("{} · {} {}", self.name, tr("bevat geen bestand dat we hier kunnen lezen; erin zit", "holds no file we can read here; in it is"), listed(&all)).into());
        }
        let among: Vec<&str> = offered.iter().map(|i| names[*i].as_str()).collect();
        let chosen = choose(wanted, &among).map_err(|e| format!("{} · {e}", self.name))?;
        let chosen: Vec<usize> = chosen.into_iter().map(|at| offered[at]).collect();
        let kept = Kept::read(folder);
        let same_names = |kept: &Kept| kept.members.iter().map(|m| &m.name).eq(chosen.iter().map(|i| &names[*i]));
        if let Some(kept) = kept.clone().filter(|kept| self.stamp.is_some() && kept.stamp == self.stamp && same_names(kept)) {
            return Ok(kept.taken(folder, false, said));
        }
        let mut members = Vec::new();
        let mut writes = Vec::new();
        for (n, i) in chosen.iter().enumerate() {
            let mut together = vec![(*i, file::suffix(&names[*i]).unwrap_or_default())];
            together.extend(self.belonging(&names, *i)?);
            let mut parts = Vec::new();
            for (at, ending) in &together {
                parts.push(self.part(*at)?.0);
                writes.push((*at, PathBuf::from(n.to_string()).join(format!("data.{ending}"))));
            }
            let file = PathBuf::from(n.to_string()).join(format!("data.{}", together[0].1));
            members.push(Member { name: names[*i].clone(), file, parts });
        }
        let same_bytes = |kept: &Kept| kept.members.iter().map(|m| &m.parts).eq(members.iter().map(|m| &m.parts));
        if let Some(kept) = kept.filter(same_bytes) {
            let origin = Origin { size: kept.origin.size, at: kept.origin.at.clone(), ..self.origin };
            let kept = Kept { stamp: self.stamp, origin, ..kept };
            keep(folder, &kept)?;
            return Ok(kept.taken(folder, false, said));
        }
        if self.far {
            let mut bytes = 0;
            for (i, _) in &writes {
                bytes += self.archive.by_index_raw(*i).map_err(|e| wrong(&self.name, &self.reach, e))?.compressed_size();
            }
            server.will_fetch(bytes)?;
        }
        let partial = folder.with_extension(format!("{}.part", std::process::id()));
        let _ = std::fs::remove_dir_all(&partial);
        for (i, to) in writes {
            let to = partial.join(to);
            std::fs::create_dir_all(to.parent().unwrap_or(&partial)).map_err(|e| e.to_string())?;
            self.write(server, i, &to).inspect_err(|_| { let _ = std::fs::remove_dir_all(&partial); })?;
        }
        let size = members.iter().flat_map(|m| &m.parts).map(|p| p.size).sum();
        let kept = Kept { stamp: self.stamp, origin: Origin { size, ..self.origin }, members };
        keep(&partial, &kept)?;
        let _ = std::fs::remove_dir_all(folder);
        std::fs::rename(&partial, folder).map_err(|e| e.to_string())?;
        Ok(kept.taken(folder, true, said))
    }
}

fn keep(folder: &Path, kept: &Kept) -> Result<(), Fault> {
    let text = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    std::fs::write(folder.join(KEPT), text).map_err(|e| e.to_string().into())
}

fn wrong(name: &str, reach: &Reach, error: ZipError) -> Fault {
    if let Some(fault) = reach.fault.borrow_mut().take() {
        return fault.told(|says| format!("{name} · {says}"));
    }
    match error {
        ZipError::UnsupportedArchive(how) => format!("{name} · {} ({how})", tr("deze zip is ingepakt op een manier die we niet lezen", "this zip is packed in a way we do not read")).into(),
        error => format!("{name} · {} ({error})", damaged()).into(),
    }
}

pub fn taken(server: &Server, url: &str, wanted: &str, readable: &dyn Fn(&str) -> bool) -> Result<Source, Fault> {
    let home = file::folder_of(server, url);
    let folder = home.join("taken").join(file::short(&wanted.to_lowercase()));
    let once = format!("{url}\n{wanted}");
    if let Some(kept) = Kept::read(&folder).filter(|_| server.has_file(&once)) {
        return Ok(Source::Zip(kept.taken(&folder, false, String::new())));
    }
    let remote = if file::has_copy(&home) || crate::sources::draft_copy::size(url).is_some() { None } else { Zip::remote(server, url)? };
    let (zip, renewed) = match remote {
        Some(zip) => (zip, None),
        None => {
            let copy = file::copy(server, url)?;
            if !copy.is_zip() {
                return Ok(Source::Other(copy));
            }
            (Zip::on_disk(&copy.data(), file::file_name(url), copy.origin())?, Some(copy.fresh))
        }
    };
    std::fs::create_dir_all(home.join("taken")).map_err(|e| e.to_string())?;
    let taken = zip.take(server, wanted, readable, &folder)?;
    server.keep_file(&once);
    Ok(Source::Zip(Taken { fresh: renewed.unwrap_or(taken.fresh), ..taken }))
}

pub fn names(server: &Server, url: &str) -> Result<Option<Vec<String>>, Fault> {
    Ok(Zip::remote(server, url)?.map(|zip| zip.names()))
}

pub fn names_fetching_a_small_one(server: &Server, url: &str, most: u64) -> Result<Option<Vec<String>>, Fault> {
    if let Some(names) = names(server, url)? {
        return Ok(Some(names));
    }
    if server.caller().content_length(url).is_ok_and(|size| size > most) {
        return Ok(None);
    }
    let copy = file::copy(server, url)?;
    if !copy.is_zip() {
        return Ok(None);
    }
    Ok(Some(Zip::on_disk(&copy.data(), file::file_name(url), copy.origin())?.names()))
}

pub fn unpack(server: &Server, zip: &Path, name: &str, to: &Path) -> Result<(), Fault> {
    let mut zip = Zip::on_disk(zip, name.to_owned(), Origin::default())?;
    let names = zip.names();
    let (mut size, mut packed) = (0u64, 0u64);
    for i in (0..names.len()).filter(|i| !names[*i].ends_with('/')) {
        size = size.saturating_add(zip.part(i)?.0.size);
        packed += zip.archive.by_index_raw(i).map_or(0, |entry| entry.compressed_size());
    }
    if too_full(size, packed) {
        return Err(format!("{name} · {} MB · {}", size >> 20, tr("deze zip wordt bij het uitpakken onwaarschijnlijk groot; daarom pakken we hem niet uit", "this zip becomes implausibly large when unpacked, so we do not unpack it")).into());
    }
    for (i, name) in names.iter().enumerate().filter(|(_, name)| !name.ends_with('/')) {
        let out = to.join(name);
        std::fs::create_dir_all(out.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
        zip.write(server, i, &out)?;
    }
    Ok(())
}
