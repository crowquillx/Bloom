//! Shows what this desktop lets Bloom do with its screens, and tries it:
//!
//! ```sh
//! cargo run -p bloom-mpv --example display                # look only
//! cargo run -p bloom-mpv --example display -- try 23.976  # HDR and this rate for five seconds
//! ```

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;

    use bloom_mpv::{Desktop, DisplayManager, DisplayOptions, DisplaySettings, Hdr, Screen, SystemDesktop};

    struct Printer;
    impl log::Log for Printer {
        fn enabled(&self, _: &log::Metadata) -> bool { true }
        fn log(&self, record: &log::Record) { if record.target().starts_with("bloom") { println!("  [{}] {}", record.level(), record.args()); } }
        fn flush(&self) {}
    }
    let _ = log::set_logger(&Printer).map(|()| log::set_max_level(log::LevelFilter::Info));

    let desktop = Arc::new(SystemDesktop::new());
    let look = || -> Result<Vec<Screen>, String> {
        let screens = desktop.screens()?;
        for screen in &screens {
            let mode = screen.mode.as_ref().map_or("unknown mode".into(), |mode| format!("{}x{} at {:.3} Hz", mode.width, mode.height, mode.hz()));
            println!("{}: {mode}, HDR {:?}, {} modes{}{}", screen.name, screen.hdr, screen.modes.len(),
                if screen.focused { ", focused" } else { "" }, if screen.primary { ", primary" } else { "" });
        }
        Ok(screens)
    };
    println!("{}", desktop.name());
    let before = match look() { Ok(screens) => screens, Err(error) => { println!("{error}"); return ExitCode::FAILURE; } };
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() != Some("try") { return ExitCode::SUCCESS; }
    let rate = arguments.next().and_then(|rate| rate.parse().ok()).unwrap_or(24.0);
    let hold = std::env::var("BLOOM_DISPLAY_HOLD").ok().and_then(|hold| hold.parse().ok()).unwrap_or(5);

    // The same steps as around a film.
    let display = DisplayManager::new(DisplaySettings::default(), DisplayOptions { desktop: Some(desktop.clone()), ..DisplayOptions::default() });
    display.capture_original_refresh_rate();
    let hdr = display.set_hdr(true);
    println!("HDR on: {hdr:?}, mpv sends it unasked: {}", display.player_must_send_hdr());
    let switched = display.set_refresh_rate(rate);
    println!("{rate} Hz: {switched:?}");
    let _ = look();
    std::thread::sleep(Duration::from_secs(hold));
    println!("HDR back: {:?}", display.set_hdr(false));
    println!("rate back: {:?}", display.restore_refresh_rate());
    let after = look().unwrap_or_default();
    let shown = |screens: &[Screen]| screens.iter().map(|screen| (screen.name.clone(), screen.mode.clone(), screen.hdr == Hdr::On)).collect::<Vec<_>>();
    if shown(&after) != shown(&before) { println!("NOT RESTORED"); return ExitCode::FAILURE; }
    let expects_hdr = before.iter().any(|screen| screen.hdr != Hdr::Unsupported);
    println!("restored");
    if hdr.is_ok() == expects_hdr { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
