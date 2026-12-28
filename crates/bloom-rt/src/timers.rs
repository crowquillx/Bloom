use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

/// Delayed callbacks on one thread. Keep callbacks short; hand real work to an `Executor`.
/// [`Timers::manual`] only moves when a test calls [`Timers::advance`]. Clones share the clock.
#[derive(Clone)]
pub struct Timers(Arc<Shared>);

struct Shared { state: Mutex<State>, changed: Condvar, started: Instant, manual: bool }

#[derive(Default)]
struct State { now: Duration, next: u64, due: BTreeMap<(Duration, u64), Job>, running: bool }

/// Cancels its callback when dropped, unless that already ran.
#[must_use = "dropping the handle cancels the timer"]
pub struct TimerHandle { owner: Weak<Shared>, key: Option<(Duration, u64)> }

impl Default for Timers {
    fn default() -> Self { Self::new() }
}

impl Timers {
    pub fn new() -> Self { Self::build(false) }
    pub fn manual() -> Self { Self::build(true) }

    fn build(manual: bool) -> Self {
        Self(Arc::new(Shared { state: Mutex::default(), changed: Condvar::new(), started: Instant::now(), manual }))
    }

    /// Time since these timers were created. Use it instead of `Instant::now` so tests control it.
    pub fn now(&self) -> Duration {
        if self.0.manual { self.0.state.lock().unwrap().now } else { self.0.started.elapsed() }
    }

    pub fn after(&self, delay: Duration, job: impl FnOnce() + Send + 'static) -> TimerHandle {
        let at = self.now() + delay;
        let mut state = self.0.state.lock().unwrap();
        let key = (at, state.next);
        state.next += 1;
        state.due.insert(key, Box::new(job));
        if !self.0.manual && !state.running {
            state.running = true;
            let owner = Arc::downgrade(&self.0);
            let started = std::thread::Builder::new().name("bloom-timers".into()).spawn(move || run(&owner));
            if started.is_err() { state.running = false; }
        }
        drop(state);
        self.0.changed.notify_one();
        TimerHandle { owner: Arc::downgrade(&self.0), key: Some(key) }
    }

    /// Moves a manual clock, running what falls due in order, including timers those callbacks set.
    pub fn advance(&self, by: Duration) {
        assert!(self.0.manual, "advance() needs Timers::manual()");
        let end = self.now() + by;
        loop {
            let mut state = self.0.state.lock().unwrap();
            match state.due.first_key_value() {
                Some((&(at, _), _)) if at <= end => {
                    let ((at, _), job) = state.due.pop_first().unwrap();
                    state.now = state.now.max(at);
                    drop(state);
                    job();
                }
                _ => { state.now = end; return; }
            }
        }
    }
}

fn run(owner: &Weak<Shared>) {
    loop {
        let Some(shared) = owner.upgrade() else { return };
        let mut state = shared.state.lock().unwrap();
        let now = shared.started.elapsed();
        match state.due.first_key_value().map(|(&(at, _), _)| at) {
            Some(at) if at <= now => {
                let (_, job) = state.due.pop_first().unwrap();
                drop(state);
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
            // An idle thread leaves; the next `after` starts another.
            None => { state.running = false; return; }
            Some(at) => drop(shared.changed.wait_timeout(state, at - now).unwrap()),
        }
    }
}

impl TimerHandle {
    pub fn cancel(mut self) { self.stop(); }

    /// Lets the timer fire without keeping the handle.
    pub fn detach(mut self) { self.key = None; }

    fn stop(&mut self) {
        let (Some(key), Some(owner)) = (self.key.take(), self.owner.upgrade()) else { return };
        let removed = owner.state.lock().unwrap().due.remove(&key);
        drop(removed);
    }
}

impl Drop for TimerHandle {
    fn drop(&mut self) { self.stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_manual_clock_fires_in_order_and_honours_cancel() {
        let (timers, (tx, rx)) = (Timers::manual(), mpsc::channel());
        let send = |n: i32| { let tx = tx.clone(); move || tx.send(n).unwrap() };
        let _late = timers.after(Duration::from_secs(2), send(2));
        let _early = timers.after(Duration::from_secs(1), send(1));
        timers.after(Duration::from_secs(1), send(9)).cancel();
        timers.advance(Duration::from_millis(999));
        assert!(rx.try_recv().is_err());
        timers.advance(Duration::from_secs(5));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(timers.now(), Duration::from_millis(5999));
    }

    #[test]
    fn a_real_clock_fires() {
        let (timers, (tx, rx)) = (Timers::new(), mpsc::channel());
        timers.after(Duration::from_millis(10), move || tx.send(()).unwrap()).detach();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
