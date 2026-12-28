use std::sync::{Mutex, MutexGuard, PoisonError};

/// A panic elsewhere must not take every later caller down with it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
