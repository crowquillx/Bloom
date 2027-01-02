//! Writes that must reach the server in order: jobs of one key run one after another, those of
//! different keys side by side.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bloom_http::CancelToken;
use bloom_rt::Executor;

use crate::sync::lock;

pub(crate) struct Lanes<T>(Arc<Inner<T>>);

type Run<T> = Box<dyn Fn(T, &CancelToken) + Send + Sync>;

struct Inner<T> {
    executor: Executor,
    run: Run<T>,
    /// A lane exists while one of its jobs runs.
    lanes: Mutex<HashMap<String, Lane<T>>>,
    idle: Condvar,
}

struct Lane<T> {
    running: CancelToken,
    waiting: VecDeque<T>,
}

impl<T: Send + 'static> Lanes<T> {
    pub fn new(name: &str, threads: usize, run: impl Fn(T, &CancelToken) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            executor: Executor::new(name, threads),
            run: Box::new(run),
            lanes: Mutex::default(),
            idle: Condvar::new(),
        }))
    }

    /// Adds a job behind the others of its key, dropping the waiting ones it `replaces`.
    pub fn push(&self, key: &str, job: T, replaces: impl Fn(&T) -> bool) {
        let mut lanes = lock(&self.0.lanes);
        if let Some(lane) = lanes.get_mut(key) {
            lane.waiting.retain(|waiting| !replaces(waiting));
            lane.waiting.push_back(job);
            return;
        }
        let running = CancelToken::new();
        lanes.insert(key.to_owned(), Lane { running: running.clone(), waiting: VecDeque::new() });
        drop(lanes);
        let (inner, key) = (self.0.clone(), key.to_owned());
        self.0.executor.spawn(move || inner.work(&key, job, running));
    }

    /// Cancels every running job that another one waits for.
    pub fn hurry(&self) {
        let blocked: Vec<_> = lock(&self.0.lanes)
            .values()
            .filter(|lane| !lane.waiting.is_empty())
            .map(|lane| lane.running.clone())
            .collect();
        blocked.iter().for_each(CancelToken::cancel);
    }

    /// Waits until every job is done. False when `limit` ends first.
    pub fn wait_idle(&self, limit: Duration) -> bool {
        self.0
            .idle
            .wait_timeout_while(lock(&self.0.lanes), limit, |lanes| !lanes.is_empty())
            .is_ok_and(|(_, wait)| !wait.timed_out())
    }
}

impl<T> Inner<T> {
    fn work(&self, key: &str, mut job: T, mut running: CancelToken) {
        loop {
            // A lane must not get stuck behind one bad job; the panic hook has already logged it.
            let _ = catch_unwind(AssertUnwindSafe(|| (self.run)(job, &running)));
            let mut lanes = lock(&self.lanes);
            let Some(next) = lanes.get_mut(key).and_then(|lane| {
                lane.running = CancelToken::new();
                lane.waiting.pop_front().map(|job| (job, lane.running.clone()))
            }) else {
                lanes.remove(key);
                self.idle.notify_all();
                return;
            };
            (job, running) = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn jobs_of_a_key_run_in_order_and_replace_waiting_ones() {
        let (started, starts) = mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let hold = gate.clone();
        let lanes = Lanes::new("test", 2, move |job: &str, _: &CancelToken| {
            started.send(job).unwrap();
            if job == "a1" {
                let _open = hold.1.wait_while(lock(&hold.0), |open| !*open);
            }
        });
        lanes.push("a", "a1", |_| false);
        assert_eq!(starts.recv(), Ok("a1"));
        lanes.push("a", "a2", |_| false);
        lanes.push("a", "a3", |waiting| *waiting == "a2");
        lanes.push("b", "b1", |_| false);
        // Another key does not wait.
        assert_eq!(starts.recv(), Ok("b1"));
        assert!(!lanes.wait_idle(Duration::from_millis(5)));
        *lock(&gate.0) = true;
        gate.1.notify_all();
        assert_eq!(starts.recv(), Ok("a3"));
        assert!(lanes.wait_idle(Duration::from_secs(5)));
        assert!(starts.try_recv().is_err());
    }

    #[test]
    fn hurry_cancels_only_what_others_wait_for() {
        let (done, ends) = mpsc::channel();
        let lanes = Lanes::new("test", 2, move |job: &str, cancel: &CancelToken| {
            if job.ends_with('1') {
                cancel.wait(Duration::from_secs(5));
            }
            done.send((job, cancel.is_canceled())).unwrap();
        });
        lanes.push("a", "a1", |_| false);
        lanes.push("a", "a2", |_| false);
        lanes.hurry();
        assert_eq!(ends.recv(), Ok(("a1", true)));
        assert_eq!(ends.recv(), Ok(("a2", false)));
        assert!(lanes.wait_idle(Duration::from_secs(5)));
    }
}
