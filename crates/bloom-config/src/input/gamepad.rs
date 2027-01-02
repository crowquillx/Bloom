//! Controller input: a thread reads the first controller it finds and turns what is held into
//! actions, repeats included.

use super::{Action, Button, InputBindings, InputContext, pads};
use crate::json::lock;
use crate::logging::category;
use bloom_rt::Signal;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(16);
/// How soon a controller plugged in later is noticed.
const SEARCH: Duration = Duration::from_secs(1);
const FIRST_REPEAT: Duration = Duration::from_millis(360);
const REPEAT: Duration = Duration::from_millis(120);

/// Reads whichever controller is there, opening one when it can.
pub(super) trait Pads {
    /// Everything held down now, or `None` without a controller. A controller that takes the
    /// place of another is announced with one `None`.
    fn poll(&mut self) -> Option<Vec<Button>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadEvent {
    /// A controller came or went.
    AvailableChanged(bool),
    /// A bound button was pressed, or is held and its action repeats.
    Triggered { action: Action, repeat: bool },
    /// The button to bind `action` to, after [`Gamepad::begin_capture`].
    Captured { action: Action, button: Button },
}

/// The controller. Events come from its own thread. Dropping it stops reading.
pub struct Gamepad { shared: Arc<Shared>, stop: Option<mpsc::Sender<()>>, thread: Option<JoinHandle<()>> }

struct Shared { bindings: InputBindings, state: Mutex<State>, events: Signal<GamepadEvent> }

#[derive(Default)]
struct State {
    available: bool,
    context: InputContext,
    capture: Option<Action>,
    /// Just captured and perhaps still held. It must not act until it was let go.
    captured: Option<Button>,
}

impl Gamepad {
    /// Subscribe before the first controller is found by passing the signal in.
    pub fn start(bindings: InputBindings, events: Signal<GamepadEvent>) -> Self {
        Self::with_pads(bindings, events, || pads::system().inspect_err(|error| {
            log::warn!(target: category::INPUT_BINDINGS, "Controllers are unavailable: {error}");
        }).ok())
    }

    fn with_pads<P: Pads>(bindings: InputBindings, events: Signal<GamepadEvent>, open: impl FnOnce() -> Option<P> + Send + 'static) -> Self {
        let shared = Arc::new(Shared { bindings, state: Mutex::default(), events });
        let (stop, stopped) = mpsc::channel();
        let run = {
            let shared = shared.clone();
            move || {
                let Some(mut pads) = open() else { return };
                let (mut held, started) = (Held::default(), Instant::now());
                loop {
                    let now = pads.poll();
                    let wait = if now.is_some() { POLL } else { SEARCH };
                    shared.handle(&held.update(now, started.elapsed()));
                    if stopped.recv_timeout(wait) != Err(mpsc::RecvTimeoutError::Timeout) { return; }
                }
            }
        };
        let thread = std::thread::Builder::new().name("bloom-gamepad".into()).spawn(run)
            .inspect_err(|error| log::warn!(target: category::INPUT_BINDINGS, "Cannot read controllers: {error}")).ok();
        Self { shared, stop: Some(stop), thread }
    }

    pub fn events(&self) -> &Signal<GamepadEvent> { &self.shared.events }

    pub fn is_available(&self) -> bool { lock(&self.shared.state).available }

    /// Which meaning buttons have from now on. See [`InputContext::current`].
    pub fn set_context(&self, context: InputContext) { lock(&self.shared.state).context = context; }

    /// Reports the next button pressed instead of running its action.
    pub fn begin_capture(&self, action: Action) { lock(&self.shared.state).capture = Some(action); }

    pub fn cancel_capture(&self) { lock(&self.shared.state).capture = None; }
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        self.stop = None;
        // An event handler may own the last handle, and a thread cannot wait for itself.
        if let Some(thread) = self.thread.take().filter(|thread| thread.thread().id() != std::thread::current().id()) { let _ = thread.join(); }
    }
}

impl Shared {
    /// Events go out with no lock held, so a handler may change the context or start a capture.
    fn handle(&self, update: &Update) {
        let changed = std::mem::replace(&mut lock(&self.state).available, update.available) != update.available;
        if changed { self.events.emit(GamepadEvent::AvailableChanged(update.available)); }
        for &(button, repeat) in &update.presses {
            let context = {
                let mut state = lock(&self.state);
                if !repeat && let Some(action) = state.capture.take() {
                    state.captured = Some(button);
                    drop(state);
                    self.events.emit(GamepadEvent::Captured { action, button });
                    // What else went down at that moment was not meant for the app either.
                    return;
                }
                if state.capture.is_some() || (repeat && state.captured == Some(button)) { continue; }
                if state.captured == Some(button) { state.captured = None; }
                state.context
            };
            let action = self.bindings.action_for_button(button, context).filter(|action| !repeat || action.repeats());
            if let Some(action) = action { self.events.emit(GamepadEvent::Triggered { action, repeat }); }
        }
    }
}

/// What a poll found: new presses first, then repeats.
#[derive(Debug, Default, PartialEq, Eq)]
struct Update { available: bool, presses: Vec<(Button, bool)> }

/// Which buttons are held and when each repeats next.
#[derive(Default)]
struct Held(Option<BTreeMap<usize, Duration>>);

impl Held {
    fn update(&mut self, pressed: Option<Vec<Button>>, now: Duration) -> Update {
        let Some(pressed) = pressed else { self.0 = None; return Update::default() };
        let index = |button: Button| button as usize;
        let Some(held) = &mut self.0 else {
            // Held while the controller connected: not a press, but it repeats like one.
            self.0 = Some(pressed.iter().map(|&button| (index(button), now + REPEAT)).collect());
            return Update { available: true, presses: Vec::new() };
        };
        held.retain(|&key, _| pressed.iter().any(|&button| index(button) == key));
        let (mut new, mut repeats) = (Vec::new(), Vec::new());
        for &button in &pressed {
            match held.get_mut(&index(button)) {
                None => { held.insert(index(button), now + FIRST_REPEAT); new.push((button, false)); }
                Some(due) if now >= *due => { *due = now + REPEAT; repeats.push((button, true)); }
                Some(_) => {}
            }
        }
        new.append(&mut repeats);
        Update { available: true, presses: new }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Paths};
    use bloom_rt::Timers;

    fn ms(ms: u64) -> Duration { Duration::from_millis(ms) }

    #[test]
    fn a_held_button_repeats_after_a_pause() {
        let mut held = Held::default();
        let mut presses = |at, buttons: &[Button]| held.update(Some(buttons.to_vec()), ms(at)).presses;
        assert_eq!(presses(0, &[]), []);
        assert_eq!(presses(16, &[Button::DpadUp]), [(Button::DpadUp, false)]);
        assert_eq!(presses(370, &[Button::DpadUp]), []);
        assert_eq!(presses(376, &[Button::DpadUp]), [(Button::DpadUp, true)]);
        assert_eq!(presses(480, &[Button::DpadUp, Button::A]), [(Button::A, false)]);
        assert_eq!(presses(500, &[Button::DpadUp, Button::A]), [(Button::DpadUp, true)]);
        assert_eq!(presses(520, &[]), []);
        assert_eq!(presses(530, &[Button::DpadUp]), [(Button::DpadUp, false)]);
    }

    #[test]
    fn what_was_held_when_the_controller_connected_is_no_press() {
        let mut held = Held::default();
        assert_eq!(held.update(None, ms(0)), Update { available: false, presses: vec![] });
        assert_eq!(held.update(Some(vec![Button::A]), ms(16)), Update { available: true, presses: vec![] });
        assert_eq!(held.update(Some(vec![Button::A, Button::B]), ms(32)).presses, [(Button::B, false)]);
        assert!(!held.update(None, ms(48)).available);
        assert_eq!(held.update(Some(vec![Button::A, Button::B]), ms(64)).presses, []);
    }

    struct Fixture { _dir: tempfile::TempDir, shared: Shared, seen: Arc<Mutex<Vec<GamepadEvent>>> }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let bindings = InputBindings::new(Config::new(Paths::under(dir.path()), Timers::manual()));
        let (seen, events) = (Arc::<Mutex<Vec<GamepadEvent>>>::default(), Signal::new());
        events.subscribe({ let seen = seen.clone(); move |event: &GamepadEvent| lock(&seen).push(*event) }).forever();
        Fixture { _dir: dir, shared: Shared { bindings, state: Mutex::default(), events }, seen }
    }

    impl Fixture {
        fn handle(&self, presses: &[(Button, bool)]) -> Vec<GamepadEvent> {
            self.shared.handle(&Update { available: true, presses: presses.to_vec() });
            std::mem::take(&mut lock(&self.seen))
        }
    }

    fn triggered(action: Action, repeat: bool) -> GamepadEvent { GamepadEvent::Triggered { action, repeat } }

    #[test]
    fn buttons_follow_the_context_and_only_some_actions_repeat() {
        let pad = fixture();
        assert_eq!(pad.handle(&[(Button::Start, false)]), [GamepadEvent::AvailableChanged(true), triggered(Action::NavMenu, false)]);
        assert_eq!(pad.handle(&[(Button::DpadUp, true), (Button::Start, true)]), [triggered(Action::NavUp, true)]);
        lock(&pad.shared.state).context = InputContext::Playback;
        assert_eq!(pad.handle(&[(Button::Start, false), (Button::LeftShoulder, true)]), [triggered(Action::PlayPause, false), triggered(Action::SeekBack, true)]);
        pad.shared.handle(&Update::default());
        assert_eq!(*lock(&pad.seen), [GamepadEvent::AvailableChanged(false)]);
    }

    #[test]
    fn capture_takes_one_press_and_keeps_it_from_the_app() {
        let pad = fixture();
        pad.handle(&[]);
        lock(&pad.shared.state).capture = Some(Action::Mute);
        assert_eq!(pad.handle(&[(Button::DpadLeft, true)]), []);
        assert_eq!(pad.handle(&[(Button::DpadUp, false), (Button::A, false)]), [GamepadEvent::Captured { action: Action::Mute, button: Button::DpadUp }]);
        // Still held from the capture.
        assert_eq!(pad.handle(&[(Button::DpadUp, true)]), []);
        assert_eq!(pad.handle(&[(Button::DpadUp, false)]), [triggered(Action::NavUp, false)]);
        assert_eq!(pad.handle(&[(Button::DpadUp, true)]), [triggered(Action::NavUp, true)]);
    }

    #[test]
    fn the_thread_reports_presses_and_stops_when_dropped() {
        struct Script(std::vec::IntoIter<Option<Vec<Button>>>);
        impl Pads for Script { fn poll(&mut self) -> Option<Vec<Button>> { self.0.next().unwrap_or(Some(vec![])) } }

        let pad = fixture();
        let (sender, receiver) = mpsc::channel();
        let events = Signal::new();
        events.subscribe({ let sender = Mutex::new(sender); move |event: &GamepadEvent| { let _ = lock(&sender).send(*event); } }).forever();
        let gamepad = Gamepad::with_pads(pad.shared.bindings.clone(), events, || Some(Script(vec![Some(vec![]), Some(vec![Button::A])].into_iter())));
        let next = || receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), GamepadEvent::AvailableChanged(true));
        assert_eq!(next(), triggered(Action::NavSelect, false));
        assert!(gamepad.is_available());
        drop(gamepad);
        assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}
