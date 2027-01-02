//! One thread for every change to a display, so an outdated switch can never overtake a newer
//! restore, and nobody has to wait for a call that hangs.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::DisplayError;
use crate::child::Cancel;

pub(super) const SETTLE_POLL: Duration = Duration::from_millis(50);

/// False once the operation was replaced or ran out of time.
pub(super) type Guard<'a> = &'a dyn Fn() -> bool;

type Job = Box<dyn FnOnce() + Send>;

/// Runs `job` after everything queued before it, whether or not anybody still waits.
pub(super) fn queue(job: impl FnOnce() + Send + 'static) {
    static WORKER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let started = std::thread::Builder::new().name("bloom-display".into()).spawn(move || for job in jobs { job(); });
        if let Err(error) = started { log::error!("no thread for display changes: {error}"); }
        Mutex::new(sender)
    });
    let _ = worker.lock().unwrap().send(Box::new(job));
}

/// Runs `job` on the display thread and waits for it until the deadline or a cancel.
pub(super) fn run<T: Send + Sync + 'static>(
    cancel: &Cancel, deadline: Duration, job: impl FnOnce(Guard) -> Result<T, DisplayError> + Send + 'static,
) -> Result<T, DisplayError> {
    let slot = Arc::new(Mutex::new(None));
    let (answer, token) = (slot.clone(), cancel.clone());
    queue(move || {
        let result = if token.is_cancelled() { Err(DisplayError::Superseded) } else { job(&|| !token.is_cancelled()) };
        *answer.lock().unwrap() = Some(result);
        token.wake();
    });
    if cancel.wait(Instant::now() + deadline, || slot.lock().unwrap().is_some()) { return Err(DisplayError::Superseded); }
    let answer = slot.lock().unwrap().take();
    answer.unwrap_or_else(|| {
        // Keeps a job that is still queued or polling from changing the display later.
        cancel.cancel();
        Err(DisplayError::TimedOut)
    })
}

pub(super) fn check(guard: Guard) -> Result<(), DisplayError> { if guard() { Ok(()) } else { Err(DisplayError::Superseded) } }
