use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{ffi, Connection, OpenFlags};

use super::ranges::{Pieces, Span};

const VFS: &CStr = c"open-infra-pages";
const LONGEST_NAME: c_int = 64;

static BOOKS: Mutex<BTreeMap<String, Arc<Pages>>> = Mutex::new(BTreeMap::new());

pub struct Pages {
    pieces: Arc<Pieces>,
    wanted: Mutex<Vec<Span>>,
}

#[repr(C)]
struct OpenBook {
    base: ffi::sqlite3_file,
    pages: *const Pages,
}

unsafe extern "C" fn open(_: *mut ffi::sqlite3_vfs, name: *const c_char, file: *mut ffi::sqlite3_file, flags: c_int, told: *mut c_int) -> c_int {
    (*file).pMethods = std::ptr::null();
    let called = if name.is_null() { None } else { CStr::from_ptr(name).to_str().ok() };
    let Some(pages) = called.and_then(|name| BOOKS.lock().ok()?.get(name).cloned()) else { return ffi::SQLITE_CANTOPEN };
    let book = file.cast::<OpenBook>();
    (*book).pages = Arc::into_raw(pages);
    (*book).base.pMethods = &METHODS;
    if !told.is_null() {
        *told = flags;
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn close(file: *mut ffi::sqlite3_file) -> c_int {
    drop(Arc::from_raw((*file.cast::<OpenBook>()).pages));
    ffi::SQLITE_OK
}

unsafe extern "C" fn read(file: *mut ffi::sqlite3_file, into: *mut c_void, amount: c_int, offset: i64) -> c_int {
    let pages = &*(*file.cast::<OpenBook>()).pages;
    let into = std::slice::from_raw_parts_mut(into.cast::<u8>(), amount as usize);
    let start = offset as u64;
    let end = (start + into.len() as u64).min(pages.pieces.size);
    into.fill(0);
    if start >= end {
        return ffi::SQLITE_IOERR_SHORT_READ;
    }
    let Some(bytes) = pages.pieces.cut(start..end) else {
        pages.wanted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(start..end);
        return ffi::SQLITE_IOERR_READ;
    };
    into[..bytes.len()].copy_from_slice(&bytes);
    if bytes.len() < into.len() { ffi::SQLITE_IOERR_SHORT_READ } else { ffi::SQLITE_OK }
}

unsafe extern "C" fn write(_: *mut ffi::sqlite3_file, _: *const c_void, _: c_int, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn truncate(_: *mut ffi::sqlite3_file, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn sized(file: *mut ffi::sqlite3_file, size: *mut i64) -> c_int {
    let pages = &*(*file.cast::<OpenBook>()).pages;
    *size = pages.pieces.size as i64;
    ffi::SQLITE_OK
}

unsafe extern "C" fn accept(_: *mut ffi::sqlite3_file, _: c_int) -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn nobody_writes(_: *mut ffi::sqlite3_file, reserved: *mut c_int) -> c_int {
    *reserved = 0;
    ffi::SQLITE_OK
}

unsafe extern "C" fn control(_: *mut ffi::sqlite3_file, _: c_int, _: *mut c_void) -> c_int {
    ffi::SQLITE_NOTFOUND
}

unsafe extern "C" fn sector(_: *mut ffi::sqlite3_file) -> c_int {
    4096
}

unsafe extern "C" fn never_changes(_: *mut ffi::sqlite3_file) -> c_int {
    ffi::SQLITE_IOCAP_IMMUTABLE
}

unsafe extern "C" fn delete(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn access(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int, found: *mut c_int) -> c_int {
    *found = 0;
    ffi::SQLITE_OK
}

unsafe extern "C" fn full_name(_: *mut ffi::sqlite3_vfs, name: *const c_char, room: c_int, into: *mut c_char) -> c_int {
    let name = CStr::from_ptr(name).to_bytes_with_nul();
    if name.len() > room as usize {
        return ffi::SQLITE_CANTOPEN;
    }
    std::ptr::copy_nonoverlapping(name.as_ptr().cast(), into, name.len());
    ffi::SQLITE_OK
}

static METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(write),
    xTruncate: Some(truncate),
    xSync: Some(accept),
    xFileSize: Some(sized),
    xLock: Some(accept),
    xUnlock: Some(accept),
    xCheckReservedLock: Some(nobody_writes),
    xFileControl: Some(control),
    xSectorSize: Some(sector),
    xDeviceCharacteristics: Some(never_changes),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};

fn register() -> c_int {
    static REGISTERED: OnceLock<c_int> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        ffi::sqlite3_initialize();
        let usual = ffi::sqlite3_vfs_find(std::ptr::null());
        if usual.is_null() {
            return ffi::SQLITE_ERROR;
        }
        let ours = Box::leak(Box::new(std::ptr::read(usual)));
        ours.iVersion = 1;
        ours.szOsFile = std::mem::size_of::<OpenBook>() as c_int;
        ours.mxPathname = LONGEST_NAME;
        ours.pNext = std::ptr::null_mut();
        ours.zName = VFS.as_ptr();
        ours.xOpen = Some(open);
        ours.xDelete = Some(delete);
        ours.xAccess = Some(access);
        ours.xFullPathname = Some(full_name);
        ffi::sqlite3_vfs_register(ours, 0)
    })
}

impl Pages {
    pub fn connect(pieces: &Arc<Pieces>) -> rusqlite::Result<(Connection, Arc<Pages>)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let registered = register();
        if registered != ffi::SQLITE_OK {
            return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(registered), None));
        }
        let pages = Arc::new(Pages { pieces: pieces.clone(), wanted: Mutex::default() });
        let name = format!("/book-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let books = || BOOKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        books().insert(name.clone(), pages.clone());
        let opened = Connection::open_with_flags_and_vfs(&name, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX, VFS);
        books().remove(&name);
        Ok((opened?, pages))
    }

    pub fn wanted(&self) -> Vec<Span> {
        std::mem::take(&mut *self.wanted.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}
