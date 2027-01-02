use std::sync::Mutex;

use crate::sync::lock;

/// An answer worth keeping. Callers that ask while it is being read wait for that one read, and
/// looking at it never waits.
pub(crate) struct Memo<T> {
    value: Mutex<Option<T>>,
    reading: Mutex<()>,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self { value: Mutex::new(None), reading: Mutex::default() }
    }
}

impl<T: Clone> Memo<T> {
    pub fn get(&self) -> Option<T> {
        lock(&self.value).clone()
    }

    pub fn set(&self, value: T) {
        *lock(&self.value) = Some(value);
    }

    /// The kept answer while `fresh` accepts it, else a new one, which is kept unless it failed.
    pub fn get_or_read<E>(&self, fresh: impl Fn(&T) -> bool, read: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        if let Some(value) = self.get().filter(&fresh) {
            return Ok(value);
        }
        let _reading = lock(&self.reading);
        if let Some(value) = self.get().filter(&fresh) {
            return Ok(value);
        }
        let value = read()?;
        self.set(value.clone());
        Ok(value)
    }
}
