//! Bloom's log: a file under the data directory, and the console on request. Every crate logs
//! through the `log` macros with a target from [`category`].

mod file;
mod redact;
mod rules;

pub use redact::{redact_network_text, redact_query_secrets};
pub use rules::{LogLevel, Rules, default_rules};

use crate::Paths;
use crate::json::lock;
use bloom_models::jiff;
use file::LogFile;
use log::{Level, Log, Metadata, Record};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

/// Log targets. Rules in the settings name these.
pub mod category {
    pub const IMAGE_CACHE: &str = "bloom.imagecache";
    pub const LIBRARY_CACHE: &str = "bloom.librarycache";
    pub const CACHE: &str = "bloom.cache";
    pub const LIBRARY: &str = "bloom.library";
    pub const VIEW_MODELS: &str = "bloom.viewmodels";
    pub const NETWORK: &str = "jellyfin.network";
    pub const PLAYBACK: &str = "bloom.playback";
    pub const PLAYBACK_TRACE: &str = "bloom.playback.trace";
    pub const PLAYBACK_IPC: &str = "bloom.playback.ipc";
    pub const TRICKPLAY: &str = "bloom.playback.trickplay";
    pub const MEDIA_SEGMENTS: &str = "bloom.mediaSegments";
    pub const LINUX_LIBMPV: &str = "bloom.playback.backend.linux.libmpv";
    pub const WINDOWS_LIBMPV: &str = "bloom.playback.backend.windows.libmpv";
    pub const BACKEND_FACTORY: &str = "bloom.playback.backend.factory";
    pub const DISPLAY_TRACE: &str = "bloom.playback.displaytrace";
    pub const GPU_TRIM: &str = "bloom.gpu.trim";
    pub const AUTH: &str = "bloom.auth";
    pub const DISCOVERY: &str = "bloom.discovery";
    pub const CONFIG: &str = "bloom.config";
    pub const INPUT_BINDINGS: &str = "bloom.input.bindings";
    pub const APP: &str = "bloom.app";
    pub const UI: &str = "bloom.ui";
    pub const SCENE_GRAPH: &str = "bloom.ui.scenegraph";
    pub const TEST: &str = "bloom.test";
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LogOptions {
    /// Also print to stdout, and warnings and errors to stderr.
    pub console: bool,
    /// `--verbose`: debug level whatever the settings say.
    pub verbose: bool,
}

/// The running log. Clones share it.
#[derive(Clone)]
pub struct Logger(Arc<Inner>);

struct Inner { options: LogOptions, path: PathBuf, file: Mutex<Option<LogFile>>, rules: RwLock<Rules> }

impl Logger {
    /// Opens the log file and becomes the process-wide logger. Do this before anything else, then
    /// call [`crate::Config::follow_logging`]. Without a writable file, lines go to the console.
    pub fn install(paths: &Paths, options: LogOptions, version: &str) -> Self {
        let logger = Self::open(paths, options);
        logger.record(Level::Info, format_args!("Logger initialized. Log file: {}", logger.0.path.display()));
        logger.record(Level::Info, format_args!("Application: Bloom {version}"));
        // A second install keeps the first logger; both write the same way.
        let _ = log::set_boxed_logger(Box::new(logger.clone()));
        log::set_max_level(logger.0.rules.read().unwrap().minimum().to_level_filter());
        logger
    }

    fn open(paths: &Paths, options: LogOptions) -> Self {
        let path = paths.log_dir().join("bloom.log");
        let file = LogFile::open(path.clone()).map_err(|error| eprintln!("Bloom cannot write its log {}: {error}", path.display())).ok();
        let options = LogOptions { console: options.console || file.is_none(), ..options };
        let rules = Rules::new(if options.verbose { LogLevel::Debug } else { LogLevel::Info }, "");
        Self(Arc::new(Inner { options, path, file: Mutex::new(file), rules: RwLock::new(rules) }))
    }

    pub fn path(&self) -> &std::path::Path { &self.0.path }

    /// Applies the settings: a level and extra rules, which win over the level's own.
    pub fn apply(&self, level: LogLevel, extra_rules: &str) {
        let rules = Rules::new(if self.0.options.verbose { LogLevel::Debug } else { level }, extra_rules);
        log::set_max_level(rules.minimum().to_level_filter());
        *self.0.rules.write().unwrap() = rules;
    }

    /// Writes the closing line. Every line is already on disk.
    pub fn shut_down(&self) { self.record(Level::Info, format_args!("Logger shutting down")); }

    fn record(&self, level: Level, message: std::fmt::Arguments<'_>) {
        let line = line(level, message);
        if let Some(file) = &mut *lock(&self.0.file) { file.write(&line); }
        // `print!` panics on a closed pipe, and a log line is not worth that.
        if self.0.options.console {
            use std::io::Write;
            let _ = if level <= Level::Warn { std::io::stderr().write_all(line.as_bytes()) } else { std::io::stdout().write_all(line.as_bytes()) };
        }
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool { self.0.rules.read().unwrap().allows(metadata.target(), metadata.level()) }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) { self.record(record.level(), format_args!("[{}] {}", record.target(), record.args())); }
    }

    fn flush(&self) {}
}

/// `[2026-01-31 20:15:00.123] [WARN] message`, in local time. Query credentials are blanked here
/// too, as a net below the call sites that redact.
fn line(level: Level, message: std::fmt::Arguments<'_>) -> String {
    let level = match level { Level::Error => "ERROR", Level::Warn => "WARN", Level::Info => "INFO", Level::Debug | Level::Trace => "DEBUG" };
    let now = jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S%.3f");
    redact_query_secrets(&format!("[{now}] [{level}] {message}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(logger: &Logger, target: &str, level: Level, message: &str) {
        logger.log(&Record::builder().target(target).level(level).args(format_args!("{message}")).build());
    }

    #[test]
    fn lines_have_the_documented_form_and_follow_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let logger = Logger::open(&paths, LogOptions::default());
        write(&logger, category::AUTH, Level::Warn, "GET /x?token=hunter2 failed");
        write(&logger, category::AUTH, Level::Debug, "hidden");
        logger.apply(LogLevel::Debug, "");
        write(&logger, category::AUTH, Level::Debug, "shown");
        logger.apply(LogLevel::Quiet, "");
        write(&logger, category::AUTH, Level::Info, "hidden");
        let text = std::fs::read_to_string(paths.log_dir().join("bloom.log")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(&lines[0][25..], " [WARN] [bloom.auth] GET /x?token=[REDACTED] failed");
        assert!(jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S%.f", &lines[0][1..24]).is_ok());
        assert!(lines[1].ends_with(" [DEBUG] [bloom.auth] shown"));
    }

    #[test]
    fn verbose_outranks_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let logger = Logger::open(&Paths::under(dir.path()), LogOptions { verbose: true, console: false });
        logger.apply(LogLevel::Quiet, "");
        assert!(logger.enabled(&Metadata::builder().target(category::APP).level(Level::Debug).build()));
    }
}
