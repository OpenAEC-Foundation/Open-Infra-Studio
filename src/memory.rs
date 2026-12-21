use std::sync::{Condvar, Mutex, Once};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(2);
static LAST_COMMAND: Mutex<Option<Instant>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();

pub fn give_back_when_quiet() {
    if !cfg!(all(target_os = "linux", target_env = "gnu")) {
        return;
    }
    static START: Once = Once::new();
    *LAST_COMMAND.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    WAKE.notify_one();
    START.call_once(|| {
        std::thread::spawn(trim_after_quiet);
    });
}

fn trim_after_quiet() {
    let mut last = LAST_COMMAND.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        last = match *last {
            None => WAKE.wait(last).unwrap_or_else(|e| e.into_inner()),
            Some(t) if t.elapsed() < QUIET => WAKE.wait_timeout(last, QUIET - t.elapsed()).unwrap_or_else(|e| e.into_inner()).0,
            Some(_) => {
                *last = None;
                drop(last);
                return_freed_pages();
                LAST_COMMAND.lock().unwrap_or_else(|e| e.into_inner())
            }
        };
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn return_freed_pages() {
    extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    unsafe { malloc_trim(0) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn return_freed_pages() {}
