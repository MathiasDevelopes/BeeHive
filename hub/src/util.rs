//! Small helpers every module uses.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often `wait_for_path` looks.
const PATH_POLL: Duration = Duration::from_millis(200);

/// Lock a mutex. A panic elsewhere doesn't make the data unusable here: the hub keeps going.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Seconds since the epoch, the way the dashboard shows times.
pub fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Whole seconds since the epoch, the way the statistics count time.
pub fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// One of our own regular expressions, written in the source: an invalid one is a bug the tests catch.
pub fn pattern(re: &str) -> regex_lite::Regex {
    regex_lite::Regex::new(re).expect("a pattern written in the source is valid")
}

/// `n` random bytes as lowercase hex.
pub fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes.iter().fold(String::with_capacity(2 * n), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

/// Equal, in time that doesn't depend on where they differ.
pub fn same_secret(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Write a file through a temporary one beside it, so a reader never sees half of it.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path)
}

/// Round to `places` decimals, for numbers people read.
pub fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round() / f
}

/// Wait until `path` exists, checking every `PATH_POLL`.
pub async fn wait_for_path(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(PATH_POLL).await;
    }
    tracing::warn!("timed out waiting for {}", path.display());
    false
}

/// A task that is stopped when this handle is dropped, so stopping its owner stops it too.
pub struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run blocking work (file copies, image encoding, password hashing) off the event loop.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("blocking task panicked")
}
