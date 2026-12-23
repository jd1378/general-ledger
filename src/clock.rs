//! Where "now" comes from.

use jiff::Timestamp;

/// Tells the time. A closure does, so a test can stop it:
///
/// ```
/// use general_ledger::{Accounting, Config};
///
/// let noon: jiff::Timestamp = "2026-03-15T12:00:00Z".parse()?;
/// let accounting = Accounting::new(Config::default()).with_clock(move || noon);
/// # Ok::<(), jiff::Error>(())
/// ```
pub trait Clock: Send + Sync {
    /// The current instant.
    fn now(&self) -> Timestamp;
}

/// The system's clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

impl<F: Fn() -> Timestamp + Send + Sync> Clock for F {
    fn now(&self) -> Timestamp {
        self()
    }
}
