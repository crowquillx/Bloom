use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Numbers successive requests so a late answer to an old one can be dropped.
#[derive(Clone, Default)]
pub struct Generation(Arc<AtomicU64>);

/// One request's number. Check [`Token::is_current`] before applying a result.
#[derive(Clone)]
pub struct Token { source: Arc<AtomicU64>, value: u64 }

impl Generation {
    pub fn new() -> Self { Self::default() }

    /// Starts a new request; every earlier token stops being current.
    pub fn begin(&self) -> Token {
        Token { value: self.0.fetch_add(1, Ordering::AcqRel) + 1, source: self.0.clone() }
    }

    /// Drops every outstanding request without starting another.
    pub fn cancel(&self) { self.0.fetch_add(1, Ordering::AcqRel); }

    /// A token for the current number, for follow-up work that belongs to the same request.
    pub fn current(&self) -> Token { Token { value: self.0.load(Ordering::Acquire), source: self.0.clone() } }
}

impl Token {
    pub fn is_current(&self) -> bool { self.source.load(Ordering::Acquire) == self.value }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_request_retires_the_old_one() {
        let requests = Generation::new();
        let first = requests.begin();
        assert!(first.is_current() && requests.current().is_current());
        let second = requests.begin();
        assert!(!first.is_current() && second.is_current());
        requests.cancel();
        assert!(!second.is_current());
    }
}
