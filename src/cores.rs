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
