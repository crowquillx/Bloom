use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Wakes the UI after state changed. Install the callback once the window exists; until then
/// (and in tests) notifying does nothing. Clones share it.
#[derive(Clone, Default)]
pub struct Notifier(Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>);

impl Notifier {
    pub fn new() -> Self { Self::default() }

    /// Sets the callback. Later calls are ignored: a process has one UI loop.
    pub fn install(&self, wake: impl Fn() + Send + Sync + 'static) { let _ = self.0.set(Box::new(wake)); }

    pub fn notify(&self) { if let Some(wake) = self.0.get() { wake(); } }
}

/// State one component owns and others read. Every [`Observable::update`] bumps the version and
/// wakes the UI. Clones share the state.
pub struct Observable<T>(Arc<Inner<T>>);

struct Inner<T> { value: Mutex<T>, version: AtomicU64, notifier: Notifier }

impl<T> Clone for Observable<T> {
    fn clone(&self) -> Self { Self(self.0.clone()) }
}

impl<T> Observable<T> {
    pub fn new(value: T, notifier: Notifier) -> Self {
        Self(Arc::new(Inner { value: Mutex::new(value), version: AtomicU64::new(0), notifier }))
    }

    /// Reads under the lock. Keep it short, and never call back into the same observable.
    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R { f(&self.lock()) }

    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let result = f(&mut self.lock());
        self.changed();
        result
    }

    /// Like `update`, but only counts as a change when `f` returns true.
    pub fn update_if(&self, f: impl FnOnce(&mut T) -> bool) -> bool {
        let changed = f(&mut self.lock());
        if changed { self.changed(); }
        changed
    }

    /// Grows with every change. Equal versions mean the UI can keep what it built.
    pub fn version(&self) -> u64 { self.0.version.load(Ordering::Acquire) }

    fn changed(&self) {
        self.0.version.fetch_add(1, Ordering::AcqRel);
        self.0.notifier.notify();
    }

    fn lock(&self) -> MutexGuard<'_, T> {
        // A panic while updating leaves stale view state, which beats taking the app down with it.
        self.0.value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl<T: Clone> Observable<T> {
    pub fn get(&self) -> T { self.read(T::clone) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn only_real_changes_wake_the_ui() {
        let (notifier, wakes) = (Notifier::new(), Arc::new(AtomicUsize::new(0)));
        let count = wakes.clone();
        notifier.install(move || { count.fetch_add(1, Ordering::SeqCst); });
        let state = Observable::new(1, notifier);
        state.update(|v| *v = 2);
        assert!(!state.update_if(|_| false));
        assert_eq!((state.get(), state.version(), wakes.load(Ordering::SeqCst)), (2, 1, 1));
    }
}
