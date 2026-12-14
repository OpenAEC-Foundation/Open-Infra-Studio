//! Files a command writes for the user: exports and reports, beside the
//! drawing or at a path the user gave. Every such file goes through here.
//!
//! How is the command's choice, carried in its target (`bridge::Writes`).
//! Typed commands, scripts and the AI tools outside managed mode write where
//! the file is asked for and replace a file of that name: the new file is
//! written under a temporary name beside it and moved over it once complete
//! ([`Output::finish`]), so a write that fails leaves the old file as it was
//! and nothing beside it. An existing file must allow writing before
//! anything is written: one the user protected, or (Windows) one a viewer
//! holds open, refuses the command before it changes the drawing. A
//! destination that is no file (a pipe, a device, a link to nothing) is
//! written into directly.
//!
//! A job of the AI tools in managed mode (`OPENAEC_BEHEERD=1`) writes only in
//! the work folder (`OPENAEC_MAP`), and never replaces or writes into a file
//! that is there: the work folder is shared, and no check before a
//! replacement can see every other writer. From the work folder each folder on the way
//! is opened by name without following a link; the file is written under a
//! new temporary name in the last one and then published without replacing
//! anything: under the name asked for, or when that name is taken, under the
//! first free `<name>-2.<ext>`, `<name>-3.<ext>` …. The command reports the
//! name the file got. A writer that needs its exact name ([`create_new`])
//! gets `AlreadyExists` instead.
//!
//! Before publishing, the folder is walked again from the work folder and
//! must be the folder written in, and `OPENAEC_MAP` must still name the work
//! folder held open since plugin load ([`hold`]). The check for links before
//! a command ([`no_links`]) reads through that same handle.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

/// Write `bytes` to `path` (see the module); the path the file got.
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<PathBuf, String> {
    let mut out = create(path)?;
    out.write_all(bytes.as_ref()).map_err(|e| format!("{}: {e}", path.display()))?;
    out.finish()
}

/// Whether this command replaces a file of the name it writes (typed
/// commands, scripts and the AI tools outside managed mode); a job in managed
/// mode never does, nor removes one (see the module).
pub fn replaces() -> bool {
    crate::bridge::target().map(|t| t.writes) != Some(crate::bridge::Writes::Fresh)
}

/// The work folder when this command writes only fresh files there (see the
/// module); `None` when it writes where asked.
fn fresh() -> Result<Option<PathBuf>, String> {
    if replaces() {
        return Ok(None);
    }
    let mode = crate::agent::Mode::from_env()?;
    Ok(Some(mode.root().ok_or("beheerde modus staat niet meer aan; niet geschreven")?.to_path_buf()))
}

/// Managed mode: hold the work folder open from its first use; later calls
/// check that `root` still names that folder (see the module).
pub fn hold(root: &Path) -> Result<(), String> {
    anchored::work_folder(root).map(drop).map_err(|e| format!("{}: {e}", root.display()))
}

/// Managed mode: the work folder holds no symbolic link and no file with
/// several hard links. Read through the held folder, never through a link;
/// an entry that goes meanwhile (another job's temporary export, published)
/// is no link.
pub fn no_links(root: &Path) -> Result<(), String> {
    anchored::no_links(root)
}

/// A file being written; [`Output::finish`] puts it in place. Dropped
/// unfinished, it leaves nothing behind (but see [`create_new`]).
pub struct Output {
    file: BufWriter<File>,
    path: PathBuf,
    place: Place,
}

/// Where the file goes once it is complete.
enum Place {
    /// It is there already: [`create_new`] outside managed mode, or a
    /// destination that is no file.
    Here,
    /// Over the file asked for, from a temporary file beside it.
    Over(Staged),
    /// Published in the work folder (managed mode).
    Fresh(anchored::Publish),
}

/// A temporary file beside `to`, removed unless it was moved over `to`.
struct Staged {
    tmp: PathBuf,
    to: PathBuf,
    done: bool,
}

/// The name of temporary file `n`: short, whatever the destination's name.
fn tmp_name(n: u32) -> String {
    format!(".open-infra-{}-{n}.tmp", std::process::id())
}

/// Outside managed mode (see the module): a temporary file beside `to` when
/// `to` is absent or a file, which must then allow writing; `to` itself
/// when it is something else that is no folder.
fn over(to: &Path) -> std::io::Result<(File, Place)> {
    match std::fs::metadata(to) {
        Ok(m) if m.is_dir() => Err(std::io::Error::new(std::io::ErrorKind::IsADirectory, "is a folder")),
        Ok(m) if m.is_file() => {
            drop(std::fs::OpenOptions::new().write(true).open(to)?);
            let (file, staged) = Staged::create(to, Some(m.permissions()))?;
            Ok((file, Place::Over(staged)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(to).is_err() => {
            let (file, staged) = Staged::create(to, None)?;
            Ok((file, Place::Over(staged)))
        }
        _ => Ok((File::create(to)?, Place::Here)),
    }
}

impl Staged {
    /// A new temporary file in the folder of `to`, with the permissions of
    /// the file it replaces. A link at `to` is followed, as writing to it
    /// would.
    fn create(to: &Path, permissions: Option<std::fs::Permissions>) -> std::io::Result<(File, Staged)> {
        let to = match std::fs::symlink_metadata(to) {
            Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(to)?,
            _ => to.to_path_buf(),
        };
        to.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
        let dir = to.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut n = 0u32;
        loop {
            let tmp = dir.join(tmp_name(n));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(file) => {
                    let staged = Staged { tmp, to, done: false };
                    if let Some(p) = permissions {
                        file.set_permissions(p)?;
                    }
                    return Ok((file, staged));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
                Err(e) => return Err(e),
            }
        }
    }

    fn done(mut self) -> std::io::Result<()> {
        std::fs::rename(&self.tmp, &self.to)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// Open `path` for writing (see the module). Fresh files get missing
/// folders made.
pub fn create(path: &Path) -> Result<Output, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let (file, place) = match fresh()? {
        None => over(path).map_err(err)?,
        Some(root) => {
            let (file, publish) = anchored::create(&root, &inside(&root, path)?, false).map_err(err)?;
            (file, Place::Fresh(publish))
        }
    };
    Ok(Output::new(file, path, place))
}

/// A new file under exactly this name, for a writer that picks a free name
/// itself: an existing entry gives `AlreadyExists`, also when it appears
/// before the file is published.
pub fn create_new(path: &Path) -> std::io::Result<Output> {
    let (file, place) = match fresh().map_err(std::io::Error::other)? {
        None => (std::fs::OpenOptions::new().write(true).create_new(true).open(path)?, Place::Here),
        Some(root) => {
            let (file, publish) = anchored::create(&root, &inside(&root, path).map_err(std::io::Error::other)?, true)?;
            (file, Place::Fresh(publish))
        }
    };
    Ok(Output::new(file, path, place))
}

impl Output {
    fn new(file: File, path: &Path, place: Place) -> Output {
        Output { file: BufWriter::with_capacity(1 << 20, file), path: path.to_path_buf(), place }
    }

    /// Write out what is buffered, put the file in place, and give the path
    /// it got.
    pub fn finish(self) -> Result<PathBuf, String> {
        self.complete()?.publish()
    }

    /// Write out what is buffered: the file is complete but not yet in
    /// place. [`Complete::publish`] puts it there; dropped, it leaves
    /// nothing behind.
    pub fn complete(mut self) -> Result<Complete, String> {
        let err = |e: std::io::Error| format!("{}: {e}", self.path.display());
        self.file.flush().map_err(err)?;
        // A pipe or a device written directly cannot be synced.
        if self.file.get_ref().metadata().map_err(err)?.is_file() {
            self.file.get_ref().sync_all().map_err(err)?;
        }
        Ok(Complete { path: self.path, place: self.place })
    }

    /// Give the file up: nothing is published. Only a file made with
    /// [`create_new`] outside managed mode (or a destination that is no
    /// file) already has its name; it is emptied through its own handle and
    /// stays (`true`), never removed by name.
    pub fn abandon(self) -> bool {
        let (file, _) = self.file.into_parts();
        match self.place {
            Place::Here => {
                let _ = file.set_len(0);
                true
            }
            Place::Over(_) | Place::Fresh(_) => false,
        }
    }
}

/// A complete file, not yet in place ([`Output::complete`]).
pub struct Complete {
    path: PathBuf,
    place: Place,
}

impl Complete {
    /// Put the file in place and give the path it got.
    pub fn publish(self) -> Result<PathBuf, String> {
        let err = |e: std::io::Error| format!("{}: {e}", self.path.display());
        match self.place {
            Place::Here => Ok(self.path),
            Place::Over(staged) => {
                staged.done().map_err(err)?;
                Ok(self.path)
            }
            Place::Fresh(p) => {
                // OPENAEC_MAP and its folder are still the session's.
                crate::agent::Mode::from_env()?;
                let name = p.done().map_err(err)?;
                Ok(self.path.with_file_name(name))
            }
        }
    }
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// For encoders that seek (PNG, JPEG): the new file is private until it is
/// published.
impl Seek for Output {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

/// The folders and file name of `path` below `root`: lexically, or else
/// after resolving the folder part (a path through another name of the work
/// folder). Never `..`, never outside.
fn inside(root: &Path, path: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let outside = || format!("{}: ligt buiten de werkmap {}", path.display(), root.display());
    let names = |rel: &Path| -> Option<Vec<std::ffi::OsString>> {
        rel.components()
            .map(|c| match c {
                Component::Normal(n) => Some(n.to_os_string()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .filter(|v| !v.is_empty())
    };
    let path = if path.is_absolute() { path.to_path_buf() } else { root.join(path) };
    if let Some(v) = path.strip_prefix(root).ok().and_then(names) {
        return Ok(v);
    }
    let (dir, name) = (path.parent().ok_or_else(outside)?, path.file_name().ok_or_else(outside)?);
    let real = crate::agent::real_path(dir).ok_or_else(outside)?;
    let mut v = real.strip_prefix(root).ok().and_then(|r| if r.as_os_str().is_empty() { Some(Vec::new()) } else { names(r) }).ok_or_else(outside)?;
    v.push(name.to_os_string());
    Ok(v)
}

#[cfg(target_os = "linux")]
mod anchored {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, CWD};
    use rustix::io::Errno;
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// The work folders as first opened, by path.
    static PINNED: Mutex<Vec<(PathBuf, OwnedFd)>> = Mutex::new(Vec::new());

    /// The work folder's handle: opened the first time, and used for every
    /// later check and write. `root` must still name that folder.
    pub fn work_folder(root: &Path) -> std::io::Result<OwnedFd> {
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        let i = match pinned.iter().position(|(p, _)| p == root) {
            Some(i) => i,
            None => {
                pinned.push((root.to_path_buf(), open_dir(CWD, root)?));
                pinned.len() - 1
            }
        };
        let held = File::from(pinned[i].1.try_clone()?);
        let (now, then) = (std::fs::metadata(root)?, held.metadata()?);
        if (now.dev(), now.ino()) != (then.dev(), then.ino()) {
            return Err(std::io::Error::other(format!("de werkmap is niet meer de map {} die bij de start open ging", root.display())));
        }
        Ok(OwnedFd::from(held))
    }

    fn open_dir(at: impl AsFd, name: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
        rustix::fs::openat(at, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
    }

    /// See `output::no_links`.
    pub fn no_links(root: &Path) -> Result<(), String> {
        let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let mut todo = vec![(work_folder(root).map_err(|e| io(root, e))?, root.to_path_buf())];
        while let Some((dir, path)) = todo.pop() {
            for entry in rustix::fs::Dir::read_from(&dir).map_err(|e| io(&path, e.into()))? {
                let entry = entry.map_err(|e| io(&path, e.into()))?;
                let name = entry.file_name();
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                let here = path.join(OsStr::from_bytes(name.to_bytes()));
                let st = match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Err(Errno::NOENT) => continue,
                    other => other.map_err(|e| io(&here, e.into()))?,
                };
                let kind = FileType::from_raw_mode(st.st_mode as _);
                if kind == FileType::Symlink || (kind == FileType::RegularFile && st.st_nlink as u64 > 1) {
                    return Err(format!("{}: een symbolische of harde link in de werkmap; in beheerde modus mag die er niet zijn", here.display()));
                }
                if kind == FileType::Directory {
                    match open_dir(&dir, name) {
                        Err(Errno::NOENT) => {}
                        Err(e) => return Err(link(e, here.as_os_str()).to_string()),
                        Ok(fd) => todo.push((fd, here)),
                    }
                }
            }
        }
        Ok(())
    }

    /// The folder of the file, opened from `root` folder by folder (made when
    /// missing and `make`), never through a link; `names` are the folders
    /// below `root` and last the file name.
    fn folder<'a>(root: &Path, names: &'a [OsString], make: bool) -> std::io::Result<(OwnedFd, &'a OsString)> {
        let (name, dirs) = names.split_last().ok_or(std::io::ErrorKind::InvalidInput)?;
        let mut dir = work_folder(root)?;
        for d in dirs {
            dir = match open_dir(&dir, d.as_os_str()) {
                Err(Errno::NOENT) if make => {
                    match rustix::fs::mkdirat(&dir, d.as_os_str(), Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(e) => return Err(e.into()),
                    }
                    open_dir(&dir, d.as_os_str())
                }
                other => other,
            }
            .map_err(|e| link(e, d))?;
        }
        Ok((dir, name))
    }

    /// A folder on the way that is a link (`ELOOP` with `O_NOFOLLOW`) or no
    /// folder.
    fn link(e: Errno, name: &OsStr) -> std::io::Error {
        match e {
            Errno::LOOP | Errno::NOTDIR => std::io::Error::other(format!("{}: een link of geen map in de werkmap; in beheerde modus mag dat niet", name.to_string_lossy())),
            e => e.into(),
        }
    }

    fn taken(name: &OsStr) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{}: bestaat al", name.to_string_lossy()))
    }

    fn same_folder(a: &OwnedFd, b: &OwnedFd) -> std::io::Result<bool> {
        let (a, b) = (rustix::fs::fstat(a)?, rustix::fs::fstat(b)?);
        Ok((a.st_dev, a.st_ino) == (b.st_dev, b.st_ino))
    }

    const NEW: OFlags = OFlags::WRONLY.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

    /// The temporary file in its folder, published by [`Publish::done`].
    pub struct Publish {
        root: PathBuf,
        names: Vec<OsString>,
        dir: OwnedFd,
        tmp: OsString,
        exact: bool,
        done: bool,
    }

    /// A temporary file in the destination's folder. `exact`: the file must
    /// get its own name (an existing entry is `AlreadyExists` now already).
    pub fn create(root: &Path, names: &[OsString], exact: bool) -> std::io::Result<(File, Publish)> {
        let (dir, name) = folder(root, names, true)?;
        if exact {
            match rustix::fs::statat(&dir, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => return Err(taken(name)),
                Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut n = 0u32;
        loop {
            let tmp = OsString::from(super::tmp_name(n));
            match rustix::fs::openat(&dir, tmp.as_os_str(), NEW, Mode::from_raw_mode(0o644)) {
                Ok(fd) => return Ok((File::from(fd), Publish { root: root.to_path_buf(), names: names.to_vec(), dir, tmp, exact, done: false })),
                Err(Errno::EXIST) if n < 1000 => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// `name` numbered: `a.csv` → `a-2.csv`, `a` → `a-2`.
    fn numbered(name: &OsStr, n: u32) -> OsString {
        let b = name.as_bytes();
        let (stem, ext) = match b.iter().rposition(|&c| c == b'.') {
            Some(i) if i > 0 => b.split_at(i),
            _ => (b, &b""[..]),
        };
        let mut out = stem.to_vec();
        out.extend_from_slice(format!("-{n}").as_bytes());
        out.extend_from_slice(ext);
        OsString::from(OsStr::from_bytes(&out))
    }

    /// The temporary file under `name`, never over an existing entry.
    fn place(dir: &OwnedFd, tmp: &OsStr, name: &OsStr) -> rustix::io::Result<()> {
        match rustix::fs::renameat_with(dir, tmp, dir, name, RenameFlags::NOREPLACE) {
            // Without RENAME_NOREPLACE a hard link is no-clobber too.
            Err(Errno::INVAL) => {
                rustix::fs::linkat(dir, tmp, dir, name, AtFlags::empty())?;
                let _ = rustix::fs::unlinkat(dir, tmp, AtFlags::empty());
                Ok(())
            }
            other => other,
        }
    }

    impl Publish {
        /// Publish the file, when its folder is still the one in the work
        /// folder: under its name, or (not `exact`) the first free numbered
        /// name. The name it got.
        pub fn done(mut self) -> std::io::Result<OsString> {
            let (again, name) = folder(&self.root, &self.names, false)?;
            if !same_folder(&again, &self.dir)? {
                return Err(std::io::Error::other(format!("{}: de map is intussen verplaatst; niet geschreven", name.to_string_lossy())));
            }
            let name = name.clone();
            for n in 1..1000 {
                let to = if n == 1 { name.clone() } else { numbered(&name, n) };
                match place(&self.dir, &self.tmp, &to) {
                    Ok(()) => {
                        self.done = true;
                        return Ok(to);
                    }
                    Err(Errno::EXIST) if self.exact => return Err(taken(&name)),
                    Err(Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Err(std::io::Error::other(format!("{}: geen vrije naam", name.to_string_lossy())))
        }
    }

    impl Drop for Publish {
        fn drop(&mut self) {
            if !self.done {
                let _ = rustix::fs::unlinkat(&self.dir, self.tmp.as_os_str(), AtFlags::empty());
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod anchored {
    use std::ffi::OsString;
    use std::fs::File;
    use std::path::Path;

    pub struct Publish;

    impl Publish {
        pub fn done(self) -> std::io::Result<OsString> {
            Err(linux_only())
        }
    }

    fn linux_only() -> std::io::Error {
        std::io::Error::other("beheerde modus bestaat alleen onder Linux")
    }

    /// Managed mode exists only in the OpenAEC SuperCloud, on Linux.
    pub fn create(_: &Path, _: &[OsString], _: bool) -> std::io::Result<(File, Publish)> {
        Err(linux_only())
    }

    pub fn work_folder(_: &Path) -> std::io::Result<()> {
        Err(linux_only())
    }

    pub fn no_links(_: &Path) -> Result<(), String> {
        Err(linux_only().to_string())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A fresh folder only this test uses.
    fn private_dir() -> Result<PathBuf, String> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("open-infra-{}-{stamp:x}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(dir)
    }

    fn names(v: &[&str]) -> Vec<std::ffi::OsString> {
        v.iter().map(|s| s.into()).collect()
    }

    #[test]
    fn anchored_writes_stay_in_the_work_folder() {
        let base = private_dir().unwrap();
        let root = base.join("werk");
        let away = base.join("elders");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&away).unwrap();
        let root = root.canonicalize().unwrap();
        let write = |names: &[std::ffi::OsString], text: &str| -> std::io::Result<String> {
            let (mut f, p) = anchored::create(&root, names, false)?;
            f.write_all(text.as_bytes())?;
            Ok(p.done()?.to_string_lossy().into_owned())
        };
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();

        // A new file, also in a folder that does not exist yet.
        assert_eq!(write(&names(&["a.csv"]), "1").unwrap(), "a.csv");
        assert_eq!(write(&names(&["sub", "b.csv"]), "2").unwrap(), "b.csv");
        assert_eq!(read("sub/b.csv"), "2");

        // Nothing there is replaced or written into: a file, a protected
        // file, a link or a hard link keeps its name and contents, and the
        // export gets the first free numbered name.
        assert_eq!(write(&names(&["a.csv"]), "nieuw").unwrap(), "a-2.csv");
        assert_eq!(write(&names(&["a.csv"]), "nieuwer").unwrap(), "a-3.csv");
        assert_eq!((read("a.csv"), read("a-2.csv"), read("a-3.csv")), ("1".into(), "nieuw".into(), "nieuwer".into()));
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(root.join("vast.csv"), "oud").unwrap();
        std::fs::set_permissions(root.join("vast.csv"), std::fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(write(&names(&["vast.csv"]), "x").unwrap(), "vast-2.csv");
        assert_eq!(read("vast.csv"), "oud");
        std::fs::write(away.join("doel.txt"), "buiten").unwrap();
        std::os::unix::fs::symlink(away.join("doel.txt"), root.join("link.csv")).unwrap();
        assert_eq!(write(&names(&["link.csv"]), "binnen").unwrap(), "link-2.csv");
        std::fs::hard_link(away.join("doel.txt"), root.join("hard.csv")).unwrap();
        assert_eq!(write(&names(&["hard.csv"]), "binnen").unwrap(), "hard-2.csv");
        assert_eq!(std::fs::read_to_string(away.join("doel.txt")).unwrap(), "buiten");
        assert_eq!(write(&names(&["zonder"]), "x").unwrap(), "zonder");
        assert_eq!(write(&names(&["zonder"]), "x").unwrap(), "zonder-2");

        // A file put there while the export was written stays as well.
        let (_, p) = anchored::create(&root, &names(&["later.csv"]), false).unwrap();
        std::fs::write(root.join("later.csv"), "van iemand anders").unwrap();
        assert_eq!(p.done().unwrap(), "later-2.csv");
        assert_eq!(read("later.csv"), "van iemand anders");

        // An exact name: never over an existing entry, also one that appears
        // before publishing.
        std::os::unix::fs::symlink(away.join("nieuw.txt"), root.join("nieuw.rcs")).unwrap();
        assert_eq!(anchored::create(&root, &names(&["nieuw.rcs"]), true).map(drop).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        let (_, p) = anchored::create(&root, &names(&["sub", "scan.las"]), true).unwrap();
        std::fs::write(root.join("sub/scan.las"), "ander").unwrap();
        assert_eq!(p.done().unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(read("sub/scan.las"), "ander");
        assert!(!away.join("nieuw.txt").exists());

        // A folder on the way that is a link: refused, nothing outside.
        std::os::unix::fs::symlink(&away, root.join("uit")).unwrap();
        assert!(write(&names(&["uit", "c.csv"]), "x").is_err());
        assert!(anchored::create(&root, &names(&["uit", "d.las"]), true).is_err());
        assert!(!away.join("c.csv").exists() && !away.join("d.las").exists());

        // A folder moved out of the work folder while the export was written:
        // nothing is published there.
        let (_, p) = anchored::create(&root, &names(&["weg", "e.csv"]), false).unwrap();
        std::fs::rename(root.join("weg"), base.join("verhuisd")).unwrap();
        assert!(p.done().is_err());
        assert_eq!(std::fs::read_dir(base.join("verhuisd")).unwrap().count(), 0);

        // An unfinished write leaves nothing behind.
        drop(anchored::create(&root, &names(&["half.csv"]), false).unwrap());
        let left: Vec<_> = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".tmp")).collect();
        assert!(left.is_empty(), "{left:?}");

        // Paths below the work folder; `..` and other folders refused.
        assert_eq!(inside(&root, &root.join("sub/b.csv")).unwrap(), names(&["sub", "b.csv"]));
        assert_eq!(inside(&root, Path::new("c.csv")).unwrap(), names(&["c.csv"]));
        assert!(inside(&root, &root.join("../elders/d.csv")).is_err());
        assert!(inside(&root, &away.join("d.csv")).is_err());

        // The check reads through the held folder: links are found, also
        // below, and a clean folder passes.
        for l in ["link.csv", "hard.csv", "uit", "nieuw.rcs"] {
            std::fs::remove_file(root.join(l)).unwrap();
        }
        no_links(&root).unwrap();
        std::os::unix::fs::symlink(&away, root.join("sub/uit")).unwrap();
        assert!(no_links(&root).unwrap_err().contains("link"));
        std::fs::remove_file(root.join("sub/uit")).unwrap();

        // The work folder is held from its first use: another folder under
        // its name is refused, by the check and by a write.
        std::fs::rename(&root, base.join("oud")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(no_links(&root).is_err());
        assert!(write(&names(&["f.csv"]), "x").is_err());
        assert!(!root.join("f.csv").exists());
        let _ = std::fs::set_permissions(base.join("oud/vast.csv"), std::fs::Permissions::from_mode(0o644));

        std::fs::remove_dir_all(&base).unwrap();
    }
}
