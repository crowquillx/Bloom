//! What Bloom used Qt's event loop for: background jobs, timers, observable state and signals.
//!
//! Work is blocking code on a [`Executor`] thread. Results land in an [`Observable`], whose
//! [`Notifier`] wakes the UI. Late answers are dropped with a [`Generation`] token.

mod executor;
mod generation;
mod observable;
pub mod parallel;
mod signal;
mod timers;

pub use executor::Executor;
pub use generation::{Generation, Token};
pub use observable::{Notifier, Observable};
pub use signal::{Signal, Subscription};
pub use timers::{TimerHandle, Timers};
