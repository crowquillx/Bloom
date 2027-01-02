//! Tests against real child processes. The executable doubles as the child: a flag makes it behave
//! like mpv or the seek preview helper instead of running tests.

mod support;

#[cfg(unix)]
mod external;
mod fake_helper;
#[cfg(unix)]
mod fake_mpv;
#[cfg(unix)]
mod process;
mod seek_preview;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(unix)]
    if args.iter().any(|arg| arg == "--fake-mpv") { std::process::exit(fake_mpv::run(&args)); }
    match args.first().map(String::as_str) {
        Some(bloom_mpv::seek_preview::HELPER_FLAG) => std::process::exit(bloom_mpv::seek_preview::run_helper(&args[1..])),
        Some(seek_preview::FAKE_FLAG) => std::process::exit(fake_helper::run(&args[1])),
        Some(seek_preview::SHUTDOWN_FLAG) => return seek_preview::shut_down_while_running(&args[1]),
        _ => {}
    }

    let mut tests: Vec<support::Test> = Vec::new();
    #[cfg(unix)]
    { tests.extend(process::TESTS); tests.extend(external::TESTS); }
    tests.extend(seek_preview::TESTS);
    support::run(&tests, &args);
}
