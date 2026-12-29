use crate::lang::tr;
use crate::read_back;
use std::sync::{Arc, Mutex};

type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

pub struct Job<T> {
    result: Slot<T>,
    status: Arc<Mutex<String>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn spawn(label: &str, f: impl FnOnce(&dyn Fn(String)) -> Result<T, String> + Send + 'static) -> Self {
        let (target, site) = crate::bridge::workbench_document();
        let result: Slot<T> = Arc::new(Mutex::new(None));
        let status = Arc::new(Mutex::new(label.to_string()));
        let (r, s) = (result.clone(), status.clone());
        std::thread::spawn(move || {
            let progress = |msg: String| {
                *s.lock().unwrap() = msg;
                super::repaint();
            };
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::bridge::with_workbench_document(target, site, || f(&progress))
            }))
            .unwrap_or_else(|_| Err(tr("interne fout in de import", "internal import error").into()));
            *r.lock().unwrap() = Some(out);
            super::repaint();
        });
        Self { result, status }
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    pub fn take(&self) -> Option<Result<T, String>> {
        self.result.lock().unwrap().take()
    }
}

impl Job<String> {
    pub fn drawing(label: &str, f: impl FnOnce(&dyn Fn(String)) -> Result<String, String> + Send + 'static) -> Self {
        Self::spawn(label, |progress| f(progress).and_then(|message| read_back::said(&message)))
    }
}

pub fn poll<T: Send + 'static>(job: &mut Option<Job<T>>) -> Option<Result<T, String>> {
    let done = job.as_ref()?.take();
    if done.is_some() {
        *job = None;
    }
    done
}
