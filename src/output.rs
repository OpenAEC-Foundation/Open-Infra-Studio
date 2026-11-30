//! Files a command writes for the user: exports and reports, beside the
//! drawing or at a path the user gave. Every such file goes through here.
//!
//! Outside managed mode a file is written where it is asked for, as before.
//! In managed mode (`OPENAEC_BEHEERD=1`) it must lie in the work folder
//! (`OPENAEC_MAP`), and the write is anchored to that folder: from the work
//! folder each folder on the way is opened by name without following a link,
//! the file is written under a new temporary name in the last one, and then
//! renamed over the destination. A link that appears after the check before
//! the command (`agent::Mode::check_links`) therefore cannot lead the write
//! outside the work folder, and an existing destination, also a link or a
//! file with several hard links, is replaced, never written through. A file
//! that may not be written is not replaced, and a replaced file keeps its
//! permissions. The work folder itself is the folder that was opened the
//! first time managed mode checked or wrote ([`pin`]): a write refuses when
//! `OPENAEC_MAP` names another folder since.

use std::fs::File;
use std::io::{BufWriter, Write};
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
    let dir = private_dir()?;
    let name = path.file_name().map(PathBuf::from).unwrap_or_else(|| "bestand".into());
    let tmp = dir.join(name);
    let result = fill(&tmp).and_then(|()| {
        let mut from = File::open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let mut out = create(path)?;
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

/// Managed mode: hold the work folder from this check on (see the module).
pub fn pin(mode: &crate::agent::Mode) -> Result<(), String> {
    match mode.root() {
        Some(root) => anchored::work_folder(root).map(drop).map_err(|e| format!("{}: {e}", root.display())),
        None => Ok(()),
    }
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
            Some(p) => p.done().map_err(err),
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
    use rustix::fs::{AtFlags, Mode, OFlags, CWD};
    use rustix::io::Errno;
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// The work folder as first opened, by its path then.
    static PINNED: Mutex<Option<(PathBuf, OwnedFd)>> = Mutex::new(None);

    /// The work folder's handle: opened once, the first time managed mode
    /// checks or writes, and used for every later write. It must still be the
    /// folder `root` names.
    pub fn work_folder(root: &Path) -> std::io::Result<OwnedFd> {
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        if pinned.is_none() {
            *pinned = Some((root.to_path_buf(), open_dir(CWD, root)?));
        }
        let Some((path, fd)) = pinned.as_ref() else { unreachable!() };
        let held = File::from(fd.try_clone()?);
        let (now, then) = (std::fs::metadata(root)?, held.metadata()?);
        if path != root || (now.dev(), now.ino()) != (then.dev(), then.ino()) {
            return Err(std::io::Error::other(format!("de werkmap is niet meer de map {} die bij de eerste controle open ging", path.display())));
        }
        Ok(OwnedFd::from(held))
    }

    /// The temporary file in its folder, to be renamed over `name`.
    pub struct Publish {
        dir: OwnedFd,
        tmp: OsString,
        name: OsString,
        done: bool,
    }

    fn open_dir(at: impl std::os::fd::AsFd, name: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
        rustix::fs::openat(at, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
    }

    /// The folder of the file, opened from `root` folder by folder (made when
    /// missing), never through a link; `names` are the folders below `root`
    /// and last the file name.
    fn folder<'a>(root: &Path, names: &'a [OsString]) -> std::io::Result<(OwnedFd, &'a OsString)> {
        let (name, dirs) = names.split_last().ok_or(std::io::ErrorKind::InvalidInput)?;
        let mut dir = work_folder(root)?;
        for d in dirs {
            dir = match open_dir(&dir, d.as_os_str()) {
                Err(Errno::NOENT) => {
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
        let (dir, name) = folder(root, names)?;
        Ok(File::from(rustix::fs::openat(&dir, name.as_os_str(), NEW, Mode::from_raw_mode(0o644))?))
    }

    /// A temporary file beside the destination, renamed over it by
    /// [`Publish::done`].
    pub fn create(root: &Path, names: &[OsString]) -> std::io::Result<(File, Publish)> {
        let (dir, name) = folder(root, names)?;
        // An existing file: replaced only when it may be written, and with
        // its permissions. A link is replaced (it is no file of the folder).
        let flags = OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let keep = match rustix::fs::openat(&dir, name.as_os_str(), flags, Mode::empty()) {
            Ok(fd) => Some(File::from(fd).metadata()?.permissions()),
            Err(Errno::NOENT | Errno::LOOP) => None,
            Err(Errno::ACCESS | Errno::PERM) => {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{}: beveiligd tegen schrijven; niet vervangen", name.to_string_lossy())));
            }
            Err(e) => return Err(e.into()),
        };
        let mut n = 0u32;
        loop {
            let tmp = OsString::from(format!(".{}.{}-{n}.tmp", name.to_string_lossy(), std::process::id()));
            match rustix::fs::openat(&dir, tmp.as_os_str(), NEW, Mode::from_raw_mode(0o644)) {
                Ok(fd) => {
                    let file = File::from(fd);
                    let publish = Publish { dir, tmp, name: name.clone(), done: false };
                    if let Some(p) = keep {
                        file.set_permissions(p)?;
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
        pub fn done(mut self) -> std::io::Result<()> {
            rustix::fs::renameat(&self.dir, self.tmp.as_os_str(), &self.dir, self.name.as_os_str())?;
            self.done = true;
            Ok(())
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

        // The work folder is held from its first use: another folder under
        // its name is refused.
        assert!(anchored::create(&away.canonicalize().unwrap(), &names(&["e.csv"])).is_err());
        std::fs::rename(&root, base.join("weg")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(write(&names(&["f.csv"]), "x").is_err());
        assert!(!root.join("f.csv").exists());
        let _ = std::fs::set_permissions(base.join("weg/vast.csv"), std::fs::Permissions::from_mode(0o644));

        std::fs::remove_dir_all(&base).unwrap();
    }
}
