use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bloom_rt::Signal;

pub type Test = (&'static str, fn());

/// Generous, because it only bounds how long a failing test hangs.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// No call into the backend may take longer, whatever the child does.
pub const CALL_LIMIT: Duration = Duration::from_millis(250);

/// The parts of libtest that cargo and nextest use: a name filter, `--exact` and `--list`.
pub fn run(tests: &[Test], args: &[String]) {
    let exact = args.iter().any(|arg| arg == "--exact");
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let wanted = |name: &str| filters.is_empty() || filters.iter().any(|filter| if exact { name == **filter } else { name.contains(filter.as_str()) });
    let tests: Vec<Test> = tests.iter().copied().filter(|(name, _)| wanted(name)).collect();
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") { for (name, _) in tests { println!("{name}: test"); } }
        return;
    }
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| while let Some((name, test)) = tests.get(next.fetch_add(1, Ordering::Relaxed)) {
                let ok = catch_unwind(AssertUnwindSafe(test)).is_ok();
                println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
                if !ok { failed.lock().unwrap().push(*name); }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    println!("\nplayer tests: {} passed; {} failed {failed:?}", tests.len() - failed.len(), failed.len());
    if !failed.is_empty() { std::process::exit(101); }
}

pub fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Records everything a signal sends.
#[derive(Clone)]
pub struct Log<E>(Arc<Mutex<Vec<E>>>);

impl<E: Clone + Send + 'static> Log<E> {
    pub fn of(signal: &Signal<E>) -> Self {
        let log = Self(Arc::default());
        let target = log.0.clone();
        signal.subscribe(move |event: &E| target.lock().unwrap().push(event.clone())).forever();
        log
    }

    pub fn pick<T>(&self, pick: impl Fn(&E) -> Option<T>) -> Vec<T> { self.0.lock().unwrap().iter().filter_map(pick).collect() }
    pub fn count(&self, is: impl Fn(&E) -> bool) -> usize { self.0.lock().unwrap().iter().filter(|event| is(event)).count() }
}

pub fn assert_quick(what: &str, call: impl FnOnce()) {
    let started = Instant::now();
    call();
    assert!(started.elapsed() < CALL_LIMIT, "{what} blocked the caller for {:?}", started.elapsed());
}

pub fn this_program() -> String { std::env::current_exe().unwrap().to_str().unwrap().to_owned() }

/// A directory removed at the end of the test.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("bloom-mpv-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn file(&self, name: &str) -> PathBuf { self.0.join(name) }
}

impl Drop for TempDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}
