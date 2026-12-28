use std::sync::{Arc, Mutex, Weak};

type Slot<E> = Arc<dyn Fn(&E) + Send + Sync>;

/// Something that happened, sent to whoever subscribed. Slots run on the emitting thread, in
/// subscription order, with no lock held, so a slot may subscribe, unsubscribe or emit.
pub struct Signal<E>(Arc<Mutex<Slots<E>>>);

struct Slots<E> { next: u64, list: Vec<(u64, Slot<E>)> }

/// Keeps a slot connected; dropping it disconnects.
#[must_use = "dropping the subscription disconnects it"]
pub struct Subscription(Option<Box<dyn FnOnce() + Send + Sync>>);

impl<E> Clone for Signal<E> {
    fn clone(&self) -> Self { Self(self.0.clone()) }
}

impl<E> Default for Signal<E> {
    fn default() -> Self { Self(Arc::new(Mutex::new(Slots { next: 0, list: Vec::new() }))) }
}

impl<E: 'static> Signal<E> {
    pub fn new() -> Self { Self::default() }

    pub fn subscribe(&self, slot: impl Fn(&E) + Send + Sync + 'static) -> Subscription {
        let mut slots = self.0.lock().unwrap();
        let id = slots.next;
        slots.next += 1;
        slots.list.push((id, Arc::new(slot)));
        let owner: Weak<Mutex<Slots<E>>> = Arc::downgrade(&self.0);
        Subscription(Some(Box::new(move || {
            let Some(slots) = owner.upgrade() else { return };
            // Drop the closure outside the lock: it may own another subscription to this signal.
            let removed = {
                let mut slots = slots.lock().unwrap();
                slots.list.iter().position(|(other, _)| *other == id).map(|at| slots.list.remove(at))
            };
            drop(removed);
        })))
    }

    pub fn emit(&self, event: E) {
        let slots: Vec<Slot<E>> = self.0.lock().unwrap().list.iter().map(|(_, slot)| slot.clone()).collect();
        for slot in slots { slot(&event); }
    }
}

impl Subscription {
    /// Leaves the slot connected for the signal's lifetime.
    pub fn forever(mut self) { self.0 = None; }
}

impl Drop for Subscription {
    fn drop(&mut self) { if let Some(disconnect) = self.0.take() { disconnect(); } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_subscription_hears_nothing_more() {
        let (signal, seen) = (Signal::new(), Arc::new(Mutex::new(Vec::new())));
        let log = seen.clone();
        let subscription = signal.subscribe(move |n: &i32| log.lock().unwrap().push(*n));
        signal.emit(1);
        drop(subscription);
        signal.emit(2);
        assert_eq!(*seen.lock().unwrap(), [1]);
    }
}
