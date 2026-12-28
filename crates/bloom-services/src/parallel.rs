//! Requests side by side. Service methods block, so the ones that ask several things wait for all
//! of them on short-lived threads instead of taking slots of the caller's executor.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::sync::lock;

/// Requests one call keeps in flight at a time.
const MAX_THREADS: usize = 6;

/// Reads every item and returns the answers in the items' order.
pub(crate) fn each<T: Sync, R: Send>(items: &[T], read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() <= 1 {
        return items.iter().map(read).collect();
    }
    let next = AtomicUsize::new(0);
    let answers: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..items.len().min(MAX_THREADS) {
            scope.spawn(|| {
                while let Some((item, slot)) = {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    items.get(index).zip(answers.get(index))
                } {
                    *lock(slot) = Some(read(item));
                }
            });
        }
    });
    answers.into_iter().filter_map(|slot| slot.into_inner().ok().flatten()).collect()
}

pub(crate) fn both<A: Send, B: Send>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    thread::scope(|scope| {
        let a = scope.spawn(a);
        let b = b();
        (a.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), b)
    })
}
