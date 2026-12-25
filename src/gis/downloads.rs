use std::cell::RefCell;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

pub(crate) const CONNECTIONS: usize = 6;

thread_local! { static RECEIVER: RefCell<Option<Weak<()>>> = const { RefCell::new(None) }; }

pub(crate) struct Ahead<T> {
    running: JoinHandle<Result<T, String>>,
    _receiver: Arc<()>,
}

pub(crate) fn ahead<T: Send + 'static>(fetch: impl FnOnce() -> Result<T, String> + Send + 'static) -> Ahead<T> {
    let receiver = Arc::new(());
    let (fetch, watched) = (crate::bridge::carried(fetch), Arc::downgrade(&receiver));
    let running = std::thread::spawn(move || {
        RECEIVER.set(Some(watched));
        fetch()
    });
    Ahead { running, _receiver: receiver }
}

impl<T> Ahead<T> {
    pub(crate) fn wait(self) -> Result<T, String> {
        self.running.join().unwrap_or_else(|panic| resume_unwind(panic))
    }
}

pub(crate) fn still_wanted() -> Result<(), String> {
    let gone = RECEIVER.with_borrow(|receiver| receiver.as_ref().is_some_and(|r| r.strong_count() == 0));
    if gone { Err("nobody waits for this download any more".into()) } else { Ok(()) }
}

pub(crate) fn side_by_side<Job: Send, Answer: Send, Error>(
    connections: usize,
    first: Vec<Job>,
    fetch: impl Fn(&Job) -> Answer + Sync,
    mut settle: impl FnMut(Job, Answer) -> Result<Vec<Job>, Error>,
) -> Result<(), Error> {
    let (jobs, queue) = mpsc::channel::<Job>();
    let queue = Mutex::new(queue);
    let abandoned = AtomicBool::new(false);
    let stop = crate::things::stop_button();
    std::thread::scope(|scope| {
        let jobs = jobs;
        let (answers, answered) = mpsc::sync_channel(connections);
        for _ in 0..connections {
            let (answers, queue, fetch, abandoned, stop) = (answers.clone(), &queue, &fetch, &abandoned, stop.clone());
            scope.spawn(move || {
                crate::things::this_thread_heeds(stop);
                loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Some(job) = next.ok().filter(|_| !abandoned.load(Ordering::Relaxed)) else { break };
                    let answer = catch_unwind(AssertUnwindSafe(|| fetch(&job)));
                    if answers.send((job, answer)).is_err() {
                        break;
                    }
                }
            });
        }
        let mut open = 0;
        let mut follow_ups = first;
        loop {
            for job in follow_ups {
                open += 1;
                let _ = jobs.send(job);
            }
            if open == 0 {
                return Ok(());
            }
            let Ok((job, answer)) = answered.recv() else { return Ok(()) };
            open -= 1;
            let settled = answer.map(|answer| settle(job, answer));
            if !matches!(settled, Ok(Ok(_))) {
                abandoned.store(true, Ordering::Relaxed);
            }
            follow_ups = settled.unwrap_or_else(|panic| resume_unwind(panic))?;
        }
    })
}
