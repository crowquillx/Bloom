//! Blocking work side by side, for a caller that waits for all of it. Short-lived threads, so that
//! it takes no slots of an executor whose thread it may itself be on.

use std::panic::resume_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Runs `work` on every item, at most `limit` at a time, and answers in the items' order. The
/// caller's thread helps. A panic in `work` reaches the caller.
pub fn each<T: Sync, R: Send>(items: &[T], limit: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let run = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else { return done };
            done.push((at, work(item)));
        }
    };
    let mut done = thread::scope(|scope| {
        let helpers: Vec<_> = (1..limit.min(items.len())).map(|_| scope.spawn(run)).collect();
        let mut done = run();
        for helper in helpers { done.extend(helper.join().unwrap_or_else(|panic| resume_unwind(panic))); }
        done
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, answer)| answer).collect()
}

/// Runs two different things side by side, `b` on the caller's thread.
pub fn both<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    thread::scope(|scope| {
        let a = scope.spawn(a);
        let b = b();
        (a.join().unwrap_or_else(|panic| resume_unwind(panic)), b)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn keeps_the_order_and_the_limit() {
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let answers = each(&(0..40).collect::<Vec<_>>(), 4, |number| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            thread::yield_now();
            running.fetch_sub(1, Ordering::SeqCst);
            number * 2
        });
        assert_eq!(answers, (0..40).map(|number| number * 2).collect::<Vec<_>>());
        assert!(most.into_inner() <= 4);
        assert!(each(&[] as &[i32], 4, |number| *number).is_empty());
        assert_eq!(each(&[1, 2], 0, |number| *number), [1, 2]);
    }

    #[test]
    fn work_overlaps_and_a_panic_is_not_swallowed() {
        let barrier = Barrier::new(3);
        each(&[(); 3], 3, |()| { barrier.wait(); });
        let pair = Barrier::new(2);
        assert_eq!(both(|| { pair.wait(); 1 }, || { pair.wait(); 2 }), (1, 2));
        assert!(std::panic::catch_unwind(|| each(&[0, 1, 2], 2, |number| assert_ne!(*number, 1))).is_err());
    }
}
