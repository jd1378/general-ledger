//! ULIDs, lower-case as the PHP package makes them: 48 bits of milliseconds, then 80 random bits, in Crockford's base32.

use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};

const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const RANDOM_BITS: u32 = 80;
const RANDOM_MASK: u128 = (1 << RANDOM_BITS) - 1;
const MAX_MILLIS: u64 = (1 << 48) - 1;

/// Makes ids that only go up: a statement lists the entries of one day in id order, and several are often written within
/// one millisecond. Uses the system's clock, never the application's [`Clock`](crate::Clock): one a test has stopped
/// would say nothing about order.
#[derive(Debug, Default)]
pub(super) struct UlidGenerator(Mutex<u128>);

/// One for the process: with one per [`Accounting`](crate::Accounting), entries made in the same millisecond through two of
/// them would be listed in any order.
pub(super) static IDS: UlidGenerator = UlidGenerator(Mutex::new(0));

impl UlidGenerator {
    pub(super) fn next(&self) -> Result<String> {
        self.next_from(0)
    }

    /// An id above every one with a time before `millis`.
    fn next_from(&self, millis: u64) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let millis = u64::try_from(now).unwrap_or(MAX_MILLIS).max(millis);
        if millis > MAX_MILLIS {
            return Err(Error::Configuration("The clock is past what a ULID can hold.".into()));
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)
            .map_err(|e| Error::Configuration(format!("The system gives no random bytes for an id: {e}.")))?;
        let fresh = (u128::from(millis) << RANDOM_BITS) | (u128::from_be_bytes(bytes) & RANDOM_MASK);

        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Within one millisecond, or when the clock was set back: count on from the last one.
        *last = if fresh >> RANDOM_BITS > *last >> RANDOM_BITS {
            fresh
        } else {
            last.checked_add(1).ok_or_else(|| Error::Configuration("No ULID is left above the last one.".into()))?
        };
        Ok(encode(*last))
    }

    /// An id above `floor`, an id another host may have made on a clock ahead of this one.
    pub(super) fn next_above(&self, floor: Option<&str>) -> Result<String> {
        let id = self.next()?;
        match floor {
            Some(floor) if id.as_str() <= floor => {
                let millis = millis(floor)
                    .ok_or_else(|| Error::Database(sqlx::Error::Decode(format!("'{floor}' is not a ULID").into())))?;
                self.next_from(millis + 1)
            }
            _ => Ok(id),
        }
    }
}

fn encode(ulid: u128) -> String {
    (0..26).rev().map(|i| char::from(ALPHABET[(ulid >> (i * 5)) as usize & 31])).collect()
}

/// The time of a ULID, in milliseconds: its first ten characters.
fn millis(ulid: &str) -> Option<u64> {
    let time = ulid.as_bytes().get(..10)?;
    time.iter().try_fold(0, |millis: u64, byte| {
        let digit = ALPHABET.iter().position(|c| *c == byte.to_ascii_lowercase())?;
        millis.checked_mul(32)?.checked_add(digit as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_only_go_up_and_look_like_laravels() {
        let ids = UlidGenerator::default();
        let mut last = String::new();
        for _ in 0..10_000 {
            let id = ids.next().unwrap();
            assert!(id > last, "{id} after {last}");
            assert_eq!(26, id.len());
            assert!(id.bytes().all(|b| ALPHABET.contains(&b)), "{id}");
            last = id;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        assert!(now.abs_diff(millis(&last).unwrap()) < 5_000);
    }

    #[test]
    fn an_id_goes_above_one_made_on_a_clock_ahead() {
        let ids = UlidGenerator::default();
        let ahead = "7zzzzzz000zzzzzzzzzzzzzzzz";
        let id = ids.next_above(Some(ahead)).unwrap();
        assert!(id.as_str() > ahead);
        assert_eq!(millis(ahead).unwrap() + 1, millis(&id).unwrap());
        // And the next one stays above it, on this host at least.
        assert!(ids.next().unwrap() > id);
        assert!(ids.next_above(Some("00000000000000000000000000")).unwrap() > id);
        // No id goes above what is not a ULID: refused, never an id in the wrong order.
        assert!(ids.next_above(Some("zzz")).is_err());
    }
}
