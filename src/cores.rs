const LEAST_PER_THREAD: usize = 1024;

pub(crate) fn count() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

pub(crate) fn map<R: Send>(items: usize, work: impl Fn(usize) -> R + Sync) -> Vec<R> {
    let part = items.div_ceil(count()).max(LEAST_PER_THREAD);
    let work = &work;
    std::thread::scope(|scope| {
        let mut parts = (0..items).step_by(part).map(|start| move || (start..(start + part).min(items)).map(work).collect::<Vec<R>>());
        let Some(first) = parts.next() else { return Vec::new() };
        let others: Vec<_> = parts.map(|part| scope.spawn(part)).collect();
        let mut all = first();
        all.reserve_exact(items - all.len());
        for other in others {
            all.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        all
    })
}

pub(crate) fn in_order<T: Send, Work: FnMut(usize) -> T>(jobs: usize, workers: usize, worker: impl Fn() -> Work + Sync, mut each: impl FnMut(T) -> bool) {
    let workers = workers.min(jobs);
    let worker = &worker;
    std::thread::scope(|scope| {
        let lanes: Vec<_> = (0..workers)
            .map(|lane| {
                let (send, receive) = std::sync::mpsc::sync_channel(1);
                scope.spawn(move || {
                    let mut work = worker();
                    (lane..jobs).step_by(workers).all(|job| send.send(work(job)).is_ok());
                });
                receive
            })
            .collect();
        for (_, lane) in (0..jobs).zip(lanes.iter().cycle()) {
            let Ok(done) = lane.recv() else { break };
            if !each(done) {
                break;
            }
        }
    });
}

#[cfg(target_os = "linux")]
pub(crate) fn free_memory() -> Option<u64> {
    let told = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = told.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    Some(line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? * 1024)
}

#[cfg(windows)]
pub(crate) fn free_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut told = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    (unsafe { GlobalMemoryStatusEx(&mut told) } != 0).then_some(told.ullAvailPhys)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn free_memory() -> Option<u64> {
    None
}
