//! Clock accessors matching Luau's `os.clock`, `os.time` and `formatTime`.

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static ORIGIN: OnceLock<Instant> = OnceLock::new();

#[inline]
fn origin() -> &'static Instant {
    ORIGIN.get_or_init(Instant::now)
}

/// Returns the time elapsed since the process started.
#[inline]
#[must_use]
pub fn monotonic() -> Duration {
    origin().elapsed()
}

/// Returns Luau's monotonic `os.clock()` value in seconds.
#[inline]
#[must_use]
pub fn os_clock() -> f64 {
    origin().elapsed().as_secs_f64()
}

/// Returns whole seconds since the Unix epoch, like Luau's `os.time()`.
#[inline]
#[must_use]
pub fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(i64::MAX, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}
