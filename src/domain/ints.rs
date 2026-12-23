//! Checked 64-bit arithmetic: a sum that does not fit is refused, never wrapped or saturated.

use crate::error::{Error, Result};

/// 2^62, half of what a 64-bit integer holds. From here on `verify()` warns of a balance, and a revaluation refuses one.
pub(crate) const HALF: i64 = 1 << 62;

/// A database integer or integral numeric as text (PostgreSQL's `sum(bigint)` is a numeric).
pub(crate) fn from_db(value: &str) -> Result<i64> {
    let text = value.trim();
    let integral = match text.split_once('.') {
        Some((whole, zeros)) if zeros.bytes().all(|b| b == b'0') => whole,
        _ => text,
    };
    integral.parse().map_err(|_| Error::Overflow(format!("Accounting sum {value} does not fit a 64-bit integer.")))
}

/// `a + b`, refusing a sum that does not fit.
pub(crate) fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or_else(|| Error::Overflow("Accounting sum does not fit a 64-bit integer.".into()))
}

/// `-a`, refusing `i64::MIN` (its negation does not fit).
pub(crate) fn neg(a: i64) -> Result<i64> {
    a.checked_neg().ok_or_else(|| Error::Overflow("Accounting amount does not fit a 64-bit integer.".into()))
}

/// The sum of `values`, refusing one that does not fit at any step.
pub(crate) fn sum(values: impl IntoIterator<Item = i64>) -> Result<i64> {
    values.into_iter().try_fold(0, add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_helpers_refuse_instead_of_overflowing() {
        assert_eq!(i64::MAX, from_db("9223372036854775807").unwrap());
        assert_eq!(i64::MIN, from_db("-9223372036854775808").unwrap());
        assert_eq!(12, from_db("12.000").unwrap());

        for refused in [
            from_db("9223372036854775808"),
            from_db("-9223372036854775809"),
            from_db("12.5"),
            from_db(""),
            from_db("1e3"),
            add(i64::MAX, 1),
            neg(i64::MIN),
            sum([i64::MAX, 1]),
        ] {
            assert!(matches!(refused, Err(Error::Overflow(_))), "{refused:?}");
        }
    }
}
