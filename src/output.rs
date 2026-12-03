//! Files a command writes for the user: exports and reports, beside the
//! drawing or at a path the user gave. Every such file goes through here.
//!
//! Outside managed mode a file is written where it is asked for, as before.
//! In managed mode (`OPENAEC_BEHEERD=1`) it must lie in the work folder
//! (`OPENAEC_MAP`), and the write is anchored to that folder: from the work
//! folder each folder on the way is opened by name without following a link,
//! the file is written under a new temporary name in the last one, and then
//! renamed over the destination. A link that appears after the check before
//! the command ([`no_links`]) therefore cannot lead the write outside the
//! work folder, and an existing destination, also a link or a file with
//! several hard links, is replaced, never written through.
//!
//! An existing file is replaced only when it may be written, and the
//! replacement keeps its owner, permissions and access ACL (or the write is
//! refused). When the export is done the destination must still be as it
//! was at the start, in the same folder of the work folder: a file
//! protected or changed meanwhile stays. The replacement swaps atomically
//! with the file it replaces; a save that still came in between is kept
//! beside it under a visible name, and a new file never replaces one that
//! appeared meanwhile.
//!
//! The work folder is held open from the first time managed mode is read
//! ([`hold`], at plugin load): the check and every write go through that
//! handle, and both refuse when the folder under the name is another one.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

/// Write `bytes` to `path` (see the module).
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    let mut out = create(path)?;
    out.write_all(bytes.as_ref()).map_err(|e| format!("{}: {e}", path.display()))?;
    out.finish()
}

/// A file that a library writes by path (SQLite, the DWG writer): `fill`
/// writes it to a private temporary path, which is then published to `path`
/// like [`write`]. Outside managed mode `fill` writes `path` itself.
pub fn by_path(path: &Path, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    if !managed()? {
        return fill(path);
    }
    // The destination as it is now, before the encoder runs: a save to it
    // while encoding is a change, not the original.
    let mut out = create(path)?;
    let dir = private_dir()?;
    let name = path.file_name().map(PathBuf::from).unwrap_or_else(|| "bestand".into());
    let tmp = dir.join(name);
    let result = fill(&tmp).and_then(|()| {
        let mut from = File::open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::io::copy(&mut from, &mut out).map_err(|e| format!("{}: {e}", path.display()))?;
        out.finish()
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// A new file at `path` that did not exist (`create_new`), for a writer that
/// picks a free name itself: an existing entry gives `AlreadyExists`. In
/// managed mode it is opened anchored to the work folder like [`create`].
pub fn create_new(path: &Path) -> std::io::Result<File> {
    let mode = crate::agent::Mode::from_env().map_err(std::io::Error::other)?;
    match mode.root() {
        None => std::fs::OpenOptions::new().write(true).create_new(true).open(path),
        Some(root) => anchored::create_new(root, &inside(root, path).map_err(std::io::Error::other)?),
    }
}

/// Managed mode: hold the work folder open from its first use; later calls
/// check that `root` still names that folder (see the module).
pub fn hold(root: &Path) -> Result<(), String> {
    anchored::work_folder(root).map(drop).map_err(|e| format!("{}: {e}", root.display()))
}

/// Managed mode: the work folder holds no symbolic link and no file with
/// several hard links. Read through the held folder, never through a link;
/// an entry that goes meanwhile (another job's temporary export, renamed
/// into place) is no link.
pub fn no_links(root: &Path) -> Result<(), String> {
    anchored::no_links(root)
}

/// A file being written; [`Output::finish`] publishes it. Dropped unfinished,
/// a managed write leaves nothing behind.
pub struct Output {
    file: BufWriter<File>,
    path: PathBuf,
    publish: Option<anchored::Publish>,
}

/// Open `path` for writing (see the module). Missing folders are made.
pub fn create(path: &Path) -> Result<Output, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let (file, publish) = match crate::agent::Mode::from_env()?.root() {
        None => {
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).map_err(err)?;
            }
            (File::create(path).map_err(err)?, None)
        }
        Some(root) => {
            let (file, publish) = anchored::create(root, &inside(root, path)?).map_err(err)?;
            (file, Some(publish))
        }
    };
    Ok(Output { file: BufWriter::with_capacity(1 << 20, file), path: path.to_path_buf(), publish })
}

impl Output {
    /// Write out what is buffered and put the file in place.
    pub fn finish(mut self) -> Result<(), String> {
        let err = |e: std::io::Error| format!("{}: {e}", self.path.display());
        self.file.flush().map_err(err)?;
        match self.publish.take() {
            Some(p) => {
                // OPENAEC_MAP and its folder are still the session's.
                crate::agent::Mode::from_env()?;
                p.done().map_err(err)
            }
            None => Ok(()),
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

fn managed() -> Result<bool, String> {
    Ok(crate::agent::Mode::from_env()?.managed())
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

/// A fresh folder only this process uses.
fn private_dir() -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("open-infra-{}-{stamp:x}", std::process::id()));
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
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
    /// missing), never through a link; `names` are the folders below `root`
    /// and last the file name.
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

    const NEW: OFlags = OFlags::WRONLY.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

    /// A new file under its own name (see `output::create_new`).
    pub fn create_new(root: &Path, names: &[OsString]) -> std::io::Result<File> {
        let (dir, name) = folder(root, names, true)?;
        Ok(File::from(rustix::fs::openat(&dir, name.as_os_str(), NEW, Mode::from_raw_mode(0o644))?))
    }

    fn refused(name: &OsStr, why: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{}: {why}; niet vervangen", name.to_string_lossy()))
    }

    /// An existing file, opened for writing to show that it may be written
    /// (it is not written). A link is no file of the folder: it is replaced.
    fn writable(dir: &OwnedFd, name: &OsStr) -> std::io::Result<Option<File>> {
        let flags = OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        match rustix::fs::openat(dir, name, flags, Mode::empty()) {
            Ok(fd) => Ok(Some(File::from(fd))),
            Err(Errno::NOENT | Errno::LOOP) => Ok(None),
            Err(Errno::ACCESS | Errno::PERM) => Err(refused(name, "beveiligd tegen schrijven")),
            Err(e) => Err(e.into()),
        }
    }

    /// The entry under `name` (not followed): which file, its owner,
    /// permissions, contents time and change time. Any change to it, also
    /// of its protection, changes this.
    #[derive(Clone, Copy, PartialEq)]
    struct Entry {
        id: (u64, u64),
        mode: u32,
        owner: (u32, u32),
        modified: (i64, i64),
        #[allow(dead_code)] // compared with the rest (PartialEq)
        changed: (i64, i64),
    }

    type Seen = Option<Entry>;

    impl Entry {
        /// The same file with the same contents and protection; its change
        /// time aside, which a rename sets.
        fn same_file(&self, other: &Entry) -> bool {
            (self.id, self.mode, self.owner, self.modified) == (other.id, other.mode, other.owner, other.modified)
        }
    }

    fn seen(dir: &OwnedFd, name: &OsStr) -> std::io::Result<Seen> {
        match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(Entry {
                id: (st.st_dev as u64, st.st_ino as u64),
                mode: st.st_mode as u32,
                owner: (st.st_uid as u32, st.st_gid as u32),
                modified: (st.st_mtime as i64, st.st_mtime_nsec as i64),
                changed: (st.st_ctime as i64, st.st_ctime_nsec as i64),
            })),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn same_folder(a: &OwnedFd, b: &OwnedFd) -> std::io::Result<bool> {
        let (a, b) = (rustix::fs::fstat(a)?, rustix::fs::fstat(b)?);
        Ok((a.st_dev, a.st_ino) == (b.st_dev, b.st_ino))
    }

    /// The replacement gets the owner, permissions and access ACL of the
    /// file it replaces, or the replacement is refused.
    fn keep(old: &File, new: &File, name: &OsStr) -> std::io::Result<()> {
        let (was, is) = (old.metadata()?, new.metadata()?);
        if (was.uid(), was.gid()) != (is.uid(), is.gid()) {
            std::os::unix::fs::fchown(new, Some(was.uid()), Some(was.gid())).map_err(|_| refused(name, "de eigenaar van het bestaande bestand blijft niet behouden"))?;
        }
        const ACL: &str = "system.posix_acl_access";
        let mut buf = vec![0u8; 64 * 1024];
        // The ACL first: setting it sets the mode, which then becomes the
        // original's again (with the ACL's mask).
        match rustix::fs::fgetxattr(old, ACL, &mut buf[..]) {
            Ok(n) => rustix::fs::fsetxattr(new, ACL, &buf[..n], rustix::fs::XattrFlags::empty()).map_err(|_| refused(name, "de toegangsrechten (ACL) van het bestaande bestand blijven niet behouden")),
            // No ACL on the original: none on the replacement either, also
            // not one inherited from the folder's default ACL.
            Err(Errno::NODATA) => match rustix::fs::fremovexattr(new, ACL) {
                Ok(()) | Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(()),
                Err(_) => Err(refused(name, "een overgeërfde ACL is niet van het nieuwe bestand te halen")),
            },
            Err(Errno::OPNOTSUPP) => Ok(()),
            Err(_) => Err(refused(name, "de toegangsrechten (ACL) van het bestaande bestand zijn niet te lezen")),
        }?;
        new.set_permissions(was.permissions())
    }

    /// The temporary file in its folder, to be renamed over `name`.
    pub struct Publish {
        root: PathBuf,
        names: Vec<OsString>,
        dir: OwnedFd,
        tmp: OsString,
        name: OsString,
        before: Seen,
        done: bool,
    }

    /// A temporary file beside the destination, renamed over it by
    /// [`Publish::done`].
    pub fn create(root: &Path, names: &[OsString]) -> std::io::Result<(File, Publish)> {
        let (dir, name) = folder(root, names, true)?;
        let old = writable(&dir, name)?;
        let before = seen(&dir, name)?;
        let mut n = 0u32;
        loop {
            let tmp = OsString::from(format!(".{}.{}-{n}.tmp", name.to_string_lossy(), std::process::id()));
            match rustix::fs::openat(&dir, tmp.as_os_str(), NEW, Mode::from_raw_mode(0o644)) {
                Ok(fd) => {
                    let file = File::from(fd);
                    let publish = Publish { root: root.to_path_buf(), names: names.to_vec(), dir, tmp, name: name.clone(), before, done: false };
                    if let Some(old) = &old {
                        keep(old, &file, name)?;
                    }
                    return Ok((file, publish));
                }
                Err(Errno::EXIST) if n < 1000 => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// A folder on the way that is a link (`ELOOP` with `O_NOFOLLOW`) or no
    /// folder.
    fn link(e: Errno, name: &OsStr) -> std::io::Error {
        match e {
            Errno::LOOP | Errno::NOTDIR => std::io::Error::other(format!("{}: een link of geen map in de werkmap; in beheerde modus mag dat niet", name.to_string_lossy())),
            e => e.into(),
        }
    }

    impl Publish {
        /// Put the file in place, when its folder is still in the work folder
        /// and the destination is still as it was at the start.
        pub fn done(mut self) -> std::io::Result<()> {
            let (dir, tmp, name) = (&self.dir, self.tmp.as_os_str(), self.name.as_os_str());
            let (again, _) = folder(&self.root, &self.names, false)?;
            if !same_folder(&again, dir)? {
                return Err(refused(name, "de map is intussen verplaatst"));
            }
            if seen(dir, name)? != self.before {
                return Err(refused(name, "intussen gewijzigd, beveiligd of neergezet"));
            }
            match self.before {
                // A new file never replaces one that appeared meanwhile.
                None => match rustix::fs::renameat_with(dir, tmp, dir, name, RenameFlags::NOREPLACE) {
                    Ok(()) => {}
                    Err(Errno::EXIST) => return Err(refused(name, "intussen neergezet")),
                    // Without RENAME_NOREPLACE a hard link is no-clobber too.
                    Err(Errno::INVAL) => match rustix::fs::linkat(dir, tmp, dir, name, AtFlags::empty()) {
                        Ok(()) => {
                            let _ = rustix::fs::unlinkat(dir, tmp, AtFlags::empty());
                        }
                        Err(Errno::EXIST) => return Err(refused(name, "intussen neergezet")),
                        Err(e) => return Err(e.into()),
                    },
                    Err(e) => return Err(e.into()),
                },
                // An existing file: swapped atomically, so the file it
                // replaced is under the temporary name afterwards. Was that
                // another save, made after the check, it stays beside.
                Some(before) => {
                    writable(dir, name)?;
                    match rustix::fs::renameat_with(dir, tmp, dir, name, RenameFlags::EXCHANGE) {
                        Ok(()) => {}
                        Err(Errno::INVAL) => return Err(refused(name, "dit bestandssysteem kan een bestand niet atomisch verwisselen")),
                        Err(e) => return Err(e.into()),
                    }
                    self.done = true;
                    if seen(dir, tmp)?.is_some_and(|was| was.same_file(&before)) {
                        let _ = rustix::fs::unlinkat(dir, tmp, AtFlags::empty());
                    } else {
                        let kept = keep_beside(dir, tmp, name)?;
                        return Err(std::io::Error::other(format!(
                            "{}: geschreven, maar intussen ook door een ander opgeslagen; die versie staat als {}",
                            name.to_string_lossy(),
                            kept.to_string_lossy()
                        )));
                    }
                }
            }
            self.done = true;
            Ok(())
        }
    }

    /// The displaced file under a free, visible name beside `name`.
    fn keep_beside(dir: &OwnedFd, tmp: &OsStr, name: &OsStr) -> std::io::Result<OsString> {
        for n in 1..1000 {
            let kept = OsString::from(format!("{}.bewaard-{n}", name.to_string_lossy()));
            match rustix::fs::renameat_with(dir, tmp, dir, kept.as_os_str(), RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(kept),
                Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(std::io::Error::other("geen vrije naam voor de bewaarde versie"))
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
        pub fn done(self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn linux_only() -> std::io::Error {
        std::io::Error::other("beheerde modus bestaat alleen onder Linux")
    }

    /// Managed mode exists only in the OpenAEC SuperCloud, on Linux.
    pub fn create(_: &Path, _: &[OsString]) -> std::io::Result<(File, Publish)> {
        Err(linux_only())
    }

    pub fn create_new(_: &Path, _: &[OsString]) -> std::io::Result<File> {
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
        let write = |names: &[std::ffi::OsString], text: &str| -> std::io::Result<()> {
            let (mut f, p) = anchored::create(&root, names)?;
            f.write_all(text.as_bytes())?;
            p.done()
        };

        // A new file, also in a folder that does not exist yet.
        write(&names(&["a.csv"]), "1").unwrap();
        write(&names(&["sub", "b.csv"]), "2").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("sub/b.csv")).unwrap(), "2");

        // A destination that is a link is replaced, not written through.
        std::fs::write(away.join("doel.txt"), "buiten").unwrap();
        std::os::unix::fs::symlink(away.join("doel.txt"), root.join("link.csv")).unwrap();
        write(&names(&["link.csv"]), "binnen").unwrap();
        assert_eq!(std::fs::read_to_string(away.join("doel.txt")).unwrap(), "buiten");
        assert!(!std::fs::symlink_metadata(root.join("link.csv")).unwrap().file_type().is_symlink());

        // A hard link to a file outside: replaced, the other file kept.
        std::fs::hard_link(away.join("doel.txt"), root.join("hard.csv")).unwrap();
        write(&names(&["hard.csv"]), "binnen").unwrap();
        assert_eq!(std::fs::read_to_string(away.join("doel.txt")).unwrap(), "buiten");

        // A folder on the way that is a link: refused, nothing outside.
        std::os::unix::fs::symlink(&away, root.join("uit")).unwrap();
        assert!(write(&names(&["uit", "c.csv"]), "x").is_err());
        assert!(!away.join("c.csv").exists());

        // A new file under its own name: never over an existing entry.
        std::os::unix::fs::symlink(away.join("nieuw.txt"), root.join("nieuw.rcs")).unwrap();
        assert_eq!(anchored::create_new(&root, &names(&["nieuw.rcs"])).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert!(!away.join("nieuw.txt").exists());
        anchored::create_new(&root, &names(&["sub", "nieuw.rcs"])).unwrap();
        assert!(anchored::create_new(&root, &names(&["uit", "nieuw.rcs"])).is_err());
        assert!(!away.join("nieuw.rcs").exists());

        // A file that may not be written stays; a replaced one keeps its
        // permissions.
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(root.join("vast.csv"), "oud").unwrap();
        std::fs::set_permissions(root.join("vast.csv"), std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(root.join("vast.csv")).is_err() {
            // (Not as root, who may write anything.)
            assert_eq!(write(&names(&["vast.csv"]), "nieuw").unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(std::fs::read_to_string(root.join("vast.csv")).unwrap(), "oud");
        }
        std::fs::write(root.join("eigen.csv"), "oud").unwrap();
        std::fs::set_permissions(root.join("eigen.csv"), std::fs::Permissions::from_mode(0o600)).unwrap();
        write(&names(&["eigen.csv"]), "nieuw").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("eigen.csv")).unwrap(), "nieuw");
        assert_eq!(std::fs::metadata(root.join("eigen.csv")).unwrap().permissions().mode() & 0o777, 0o600);

        // An unfinished write leaves nothing behind.
        drop(anchored::create(&root, &names(&["half.csv"])).unwrap());
        let left: Vec<_> = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".tmp")).collect();
        assert!(left.is_empty(), "{left:?}");

        // Paths below the work folder; `..` and other folders refused.
        assert_eq!(inside(&root, &root.join("sub/b.csv")).unwrap(), names(&["sub", "b.csv"]));
        assert_eq!(inside(&root, Path::new("c.csv")).unwrap(), names(&["c.csv"]));
        assert!(inside(&root, &root.join("../elders/d.csv")).is_err());
        assert!(inside(&root, &away.join("d.csv")).is_err());

        // The destination must still be as it was when the export started:
        // protected, changed or put there meanwhile, it stays.
        std::fs::write(root.join("los.csv"), "oud").unwrap();
        let (mut f, p) = anchored::create(&root, &names(&["los.csv"])).unwrap();
        f.write_all(b"nieuw").unwrap();
        std::fs::set_permissions(root.join("los.csv"), std::fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(p.done().unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(root.join("los.csv")).unwrap(), "oud");
        let (_, p) = anchored::create(&root, &names(&["later.csv"])).unwrap();
        std::fs::write(root.join("later.csv"), "van iemand anders").unwrap();
        assert!(p.done().is_err());
        assert_eq!(std::fs::read_to_string(root.join("later.csv")).unwrap(), "van iemand anders");

        // The check reads through the held folder: links are found, also
        // below, and a clean folder passes.
        std::fs::remove_file(root.join("link.csv")).unwrap();
        std::fs::remove_file(root.join("uit")).unwrap();
        std::fs::remove_file(root.join("nieuw.rcs")).unwrap();
        no_links(&root).unwrap();
        std::os::unix::fs::symlink(&away, root.join("sub/uit")).unwrap();
        assert!(no_links(&root).unwrap_err().contains("link"));
        std::fs::remove_file(root.join("sub/uit")).unwrap();

        // The work folder is held from its first use: another folder under
        // its name is refused, by the check and by a write.
        std::fs::rename(&root, base.join("weg")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(no_links(&root).is_err());
        assert!(write(&names(&["f.csv"]), "x").is_err());
        assert!(!root.join("f.csv").exists());
        let _ = std::fs::set_permissions(base.join("weg/vast.csv"), std::fs::Permissions::from_mode(0o644));

        std::fs::remove_dir_all(&base).unwrap();
    }
}
