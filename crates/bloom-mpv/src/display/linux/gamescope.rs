//! gamescope, SteamOS' game mode. It shows one full-screen program at a time. HDR is a property of
//! its X11 root window, the refresh rate a request of its own Wayland protocol.
//!
//! It takes whole rates only, and shows the highest one the display has that the wanted rate
//! divides. It goes back to the display's highest rate when asked for none.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection as Wayland, Dispatch, EventQueue, QueueHandle};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode, Window};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use self::protocol::gamescope_control::{self, DisplayFlag, Feature, GamescopeControl, TargetRefreshCycleFlag};
use super::super::desktop::{Desktop, Hdr, Mode, Screen};
use super::wayland;
use super::x11::{connect, failed};

#[allow(dead_code, non_camel_case_types, unused_imports, clippy::all)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/gamescope-control.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/gamescope-control.xml");
}

const SUPPORTED: &str = "GAMESCOPE_DISPLAY_SUPPORTS_HDR";
const ENABLED: &str = "GAMESCOPE_DISPLAY_HDR_ENABLED";
/// Set by gamescope itself, also when it was started with `--hdr-enabled`.
const FEEDBACK: &str = "GAMESCOPE_HDR_OUTPUT_FEEDBACK";
/// The rate of the display, rounded to whole hertz.
const REFRESH: &str = "GAMESCOPE_DISPLAY_REFRESH_RATE_FEEDBACK";
/// The display follows the program's frames right now. gamescope then switches no rates.
const VARIABLE: &str = "GAMESCOPE_VRR_FEEDBACK";

/// gamescope waits 0.6 seconds before it switches.
const SWITCH: Duration = Duration::from_millis(2500);

/// `asked` holds while the display shows a rate Bloom asked for, `refuses` after it did not.
#[derive(Default)]
pub(super) struct Gamescope { asked: Mutex<bool>, refuses: AtomicBool }

fn read(connection: &RustConnection, root: Window, name: &str) -> Result<Option<u32>, String> {
    let atom = connection.intern_atom(false, name.as_bytes()).map_err(failed)?.reply().map_err(failed)?.atom;
    let value = connection.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1).map_err(failed)?.reply().map_err(failed)?;
    Ok(value.value32().and_then(|mut values| values.next()))
}

#[derive(Default)]
struct State { rates: Vec<u32>, internal: bool, only_rate: bool, synced: bool }

struct Session { connection: Wayland, queue: EventQueue<State>, state: State, control: GamescopeControl }

impl Session {
    fn open() -> Result<Self, String> {
        let name = std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").ok_or("gamescope names no socket")?;
        let socket = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name);
        let (connection, globals, mut queue) = wayland::connect_to::<State>(&socket)?;
        let handle = queue.handle();
        // Version 2 brought the rates.
        let control = globals.bind::<GamescopeControl, _, _>(&handle, 2..=2, ()).map_err(|error| error.to_string())?;
        let mut state = State::default();
        connection.display().sync(&handle, ());
        wayland::wait(&connection, &mut queue, &mut state, |state| state.synced)?;
        Ok(Self { connection, queue, state, control })
    }

    /// Asks for `rate`, or for none with 0. It stays asked for after this connection.
    fn ask(&mut self, rate: u32) -> Result<(), String> {
        // Without the last one gamescope would also hold programs to that many frames.
        let mut flags = TargetRefreshCycleFlag::AllowRefreshSwitching | TargetRefreshCycleFlag::OnlyChangeRefreshRate;
        if self.state.internal { flags |= TargetRefreshCycleFlag::InternalDisplay; }
        self.control.set_app_target_refresh_cycle(rate, flags);
        self.state.synced = false;
        self.connection.display().sync(&self.queue.handle(), ());
        wayland::wait(&self.connection, &mut self.queue, &mut self.state, |state| state.synced)
    }
}

/// The rates gamescope can be brought to: those without a higher one it would take instead.
fn reachable(rates: &[u32]) -> Vec<u32> {
    let mut reachable: Vec<u32> = rates.iter().copied().filter(|rate| *rate > 0 && !rates.iter().any(|other| other > rate && other % rate == 0)).collect();
    reachable.sort_unstable();
    reachable.dedup();
    reachable
}

/// gamescope makes some of its modes itself, and their rate can round to the next number.
fn shown(rates: &[u32], feedback: u32) -> u32 { rates.iter().copied().min_by_key(|rate| rate.abs_diff(feedback)).filter(|rate| rate.abs_diff(feedback) <= 1).unwrap_or(feedback) }

/// Its size says nothing, as programs get one of their own.
fn mode(rate: u32) -> Mode { Mode { refresh: rate * 1000, ..Mode::default() } }

impl Gamescope {
    fn modes(&self, variable: bool, feedback: u32) -> (Vec<Mode>, Mode) {
        let session = Session::open().map_err(|error| log::debug!("gamescope tells no refresh rates: {error}")).ok();
        let state = session.map(|session| session.state).unwrap_or_default();
        let current = shown(&state.rates, feedback);
        // Anything but the highest rate was asked for in Steam. Asking for another would forget it.
        let taken = state.rates.iter().max() != Some(&current) && !*self.asked.lock().unwrap();
        let fixed = variable || taken || !state.only_rate || self.refuses.load(Ordering::Relaxed);
        (if fixed { Vec::new() } else { reachable(&state.rates).into_iter().map(mode).collect() }, mode(current))
    }
}

impl Desktop for Gamescope {
    fn name(&self) -> String { "gamescope".into() }

    fn screens(&self) -> Result<Vec<Screen>, String> {
        let (connection, root) = connect()?;
        let is = |name| read(&connection, root, name).map(|value| value == Some(1));
        // X11 tells mpv nothing about the screen, so even with HDR on it has to send HDR unasked.
        let hdr = if is(FEEDBACK)? { Hdr::Automatic } else if is(SUPPORTED)? { Hdr::Off } else { Hdr::Unsupported };
        let (modes, mode) = match read(&connection, root, REFRESH)?.filter(|rate| *rate > 0) {
            Some(feedback) => { let (modes, mode) = self.modes(is(VARIABLE)?, feedback); (modes, Some(mode)) }
            None => (Vec::new(), None),
        };
        Ok(vec![Screen { name: "gamescope".into(), modes, mode, hdr, focused: true, primary: false }])
    }

    fn set_hdr(&self, _: &str, on: bool) -> Result<(), String> {
        let (connection, root) = connect()?;
        let atom = connection.intern_atom(false, ENABLED.as_bytes()).map_err(failed)?.reply().map_err(failed)?.atom;
        connection.change_property32(PropMode::REPLACE, root, atom, AtomEnum::CARDINAL, &[on.into()]).map_err(failed)?.check().map_err(failed)?;
        connection.flush().map_err(failed)
    }

    fn set_mode(&self, _: &str, mode: &Mode) -> Result<(), String> {
        let (rate, mut session) = (mode.refresh / 1000, Session::open()?);
        let highest = session.state.rates.iter().max() == Some(&rate);
        session.ask(if highest { 0 } else { rate })?;
        *self.asked.lock().unwrap() = true;
        let (connection, root) = connect()?;
        let until = Instant::now() + SWITCH;
        while shown(&session.state.rates, read(&connection, root, REFRESH)?.unwrap_or(0)) != rate {
            if Instant::now() >= until {
                // It would still switch later, such as once another program comes to the front.
                session.ask(0)?;
                // Every film would wait for this in vain.
                self.refuses.store(true, Ordering::Relaxed);
                return Err(format!("gamescope did not switch to {rate} Hz"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if highest { *self.asked.lock().unwrap() = false; }
        Ok(())
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Wayland, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlCallback, ()> for State {
    fn event(state: &mut Self, _: &WlCallback, _: wl_callback::Event, (): &(), _: &Wayland, _: &QueueHandle<Self>) { state.synced = true; }
}

impl Dispatch<GamescopeControl, ()> for State {
    fn event(state: &mut Self, _: &GamescopeControl, event: gamescope_control::Event, (): &(), _: &Wayland, _: &QueueHandle<Self>) {
        use wayland_client::WEnum;
        match event {
            gamescope_control::Event::FeatureSupport { feature, .. } => state.only_rate |= feature == Feature::RefreshCycleOnlyChangeRefreshRate as u32,
            gamescope_control::Event::ActiveDisplayInfo { display_flags, valid_refresh_rates, .. } => {
                state.internal = matches!(display_flags, WEnum::Value(flags) if flags.contains(DisplayFlag::InternalDisplay));
                // An array of 32 bit numbers.
                state.rates = valid_refresh_rates.as_chunks::<4>().0.iter().map(|rate| u32::from_ne_bytes(*rate)).collect();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamescope_doubles_what_it_can() {
        assert_eq!(reachable(&[24, 25, 30, 50, 60]), [24, 50, 60]);
        assert_eq!(reachable(&[24, 25, 30, 50, 60, 100, 120, 120]), [100, 120]);
        assert_eq!(reachable(&[40, 45, 48, 50, 60, 90]), [40, 48, 50, 60, 90]);
        assert_eq!(reachable(&[60]), [60]);
        assert!(reachable(&[0]).is_empty());
    }

    #[test]
    fn a_made_up_mode_may_be_one_off() {
        assert_eq!(shown(&[24, 50, 60], 60), 60);
        assert_eq!(shown(&[24, 50, 60], 49), 50);
        assert_eq!(shown(&[24, 50, 60], 55), 55);
        assert_eq!(shown(&[59, 60], 60), 60);
    }
}
