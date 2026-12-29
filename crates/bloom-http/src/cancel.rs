use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Stops the requests it was given to, from any thread. Clones share the state.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<Inner>);

#[derive(Default)]
struct Inner { canceled: AtomicBool, hooks: Mutex<Hooks>, changed: Condvar }

#[derive(Default)]
struct Hooks { next: u64, list: BTreeMap<u64, Box<dyn FnOnce() + Send>> }

/// Removes its hook when dropped. The hook is not running once the drop returns.
pub(crate) struct CancelHook { owner: CancelToken, id: Option<u64> }

impl CancelToken {
    pub fn new() -> Self { Self::default() }

    /// Whether both cancel the same thing.
    pub fn is_same(&self, other: &Self) -> bool { Arc::ptr_eq(&self.0, &other.0) }

    pub fn is_canceled(&self) -> bool { self.0.canceled.load(Ordering::Acquire) }

    pub fn cancel(&self) {
        // Hooks run under the lock so that dropping a `CancelHook` waits for its hook. Otherwise a
        // late one could close a connection that already went back to the pool.
        let mut hooks = self.0.hooks.lock().unwrap();
        if self.0.canceled.swap(true, Ordering::AcqRel) { return; }
        for (_, hook) in std::mem::take(&mut hooks.list) { hook(); }
        self.0.changed.notify_all();
    }

    /// Sleeps, returning early with `true` if canceled.
    pub fn wait(&self, delay: Duration) -> bool {
        let end = Instant::now().checked_add(delay);
        let mut hooks = self.0.hooks.lock().unwrap();
        loop {
            if self.is_canceled() { return true; }
            let left = end.map_or(Duration::MAX, |end| end.saturating_duration_since(Instant::now()));
            if left.is_zero() { return false; }
            hooks = self.0.changed.wait_timeout(hooks, left).unwrap().0;
        }
    }

    /// Runs `hook` on cancellation, at once if that already happened. The hook must be short and
    /// must not use this token.
    pub(crate) fn on_cancel(&self, hook: impl FnOnce() + Send + 'static) -> CancelHook {
        let mut hooks = self.0.hooks.lock().unwrap();
        if self.is_canceled() {
            drop(hooks);
            hook();
            return CancelHook { owner: self.clone(), id: None };
        }
        let id = hooks.next;
        hooks.next += 1;
        hooks.list.insert(id, Box::new(hook));
        CancelHook { owner: self.clone(), id: Some(id) }
    }
}

impl Drop for CancelHook {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let removed = self.owner.0.hooks.lock().unwrap().list.remove(&id);
        drop(removed);
    }
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CancelToken").field(&self.is_canceled()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_ends_early_and_hooks_run_once() {
        let token = CancelToken::new();
        assert!(!token.wait(Duration::from_millis(1)));
        let ran = Arc::new(Mutex::new(Vec::new()));
        let push = |n: i32| { let ran = ran.clone(); move || ran.lock().unwrap().push(n) };
        let _kept = token.on_cancel(push(1));
        drop(token.on_cancel(push(2)));
        let other = token.clone();
        let worker = std::thread::spawn(move || other.wait(Duration::from_secs(60)));
        token.cancel();
        token.cancel();
        assert!(worker.join().unwrap());
        let _late = token.on_cancel(push(3));
        assert_eq!(*ran.lock().unwrap(), [1, 3]);
    }
}
