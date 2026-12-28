use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

/// Runs blocking jobs on a bounded set of threads, started on demand and retired when idle.
/// Clones share the pool. `Executor::inline()` runs each job on the caller, for tests.
#[derive(Clone)]
pub struct Executor(Kind);

#[derive(Clone)]
enum Kind { Inline, Pool(Arc<Pool>) }

struct Pool { name: String, max: usize, queue: Mutex<Queue>, ready: Condvar }

#[derive(Default)]
struct Queue { jobs: VecDeque<Job>, threads: usize, idle: usize }

const IDLE_EXIT: Duration = Duration::from_secs(20);

impl Executor {
    pub fn new(name: &str, max_threads: usize) -> Self {
        Self(Kind::Pool(Arc::new(Pool {
            name: name.to_owned(), max: max_threads.max(1), queue: Mutex::default(), ready: Condvar::new(),
        })))
    }

    pub fn inline() -> Self { Self(Kind::Inline) }

    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let pool = match &self.0 {
            Kind::Inline => return job(),
            Kind::Pool(pool) => pool,
        };
        let mut queue = pool.queue.lock().unwrap();
        queue.jobs.push_back(Box::new(job));
        // `idle` counts waiting threads, not jobs already promised to them, so compare to the backlog.
        if queue.jobs.len() > queue.idle && queue.threads < pool.max {
            queue.threads += 1;
            let worker = pool.clone();
            let started = std::thread::Builder::new().name(pool.name.clone()).spawn(move || worker.work());
            if started.is_err() { queue.threads -= 1; }
        }
        drop(queue);
        pool.ready.notify_one();
    }
}

impl Pool {
    fn work(&self) {
        let mut queue = self.queue.lock().unwrap();
        loop {
            if let Some(job) = queue.jobs.pop_front() {
                drop(queue);
                // One bad job must not shrink the pool; the panic hook has already logged it.
                let _ = catch_unwind(AssertUnwindSafe(job));
                queue = self.queue.lock().unwrap();
                continue;
            }
            queue.idle += 1;
            let (guard, wait) = self.ready.wait_timeout(queue, IDLE_EXIT).unwrap();
            queue = guard;
            queue.idle -= 1;
            if wait.timed_out() && queue.jobs.is_empty() {
                queue.threads -= 1;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc};

    #[test]
    fn runs_jobs_side_by_side_and_survives_a_panic() {
        let pool = Executor::new("t", 3);
        pool.spawn(|| panic!("expected by this test"));
        let barrier = Arc::new(Barrier::new(3));
        let (tx, rx) = mpsc::channel();
        for _ in 0..3 {
            let (barrier, tx) = (barrier.clone(), tx.clone());
            pool.spawn(move || { barrier.wait(); tx.send(()).unwrap(); });
        }
        for _ in 0..3 { rx.recv_timeout(Duration::from_secs(5)).unwrap(); }
    }
}
