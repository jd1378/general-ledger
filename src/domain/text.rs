//! Checks on text before it is stored.

use crate::error::{Error, Result};

/// Refused here, not as a database error (or silently kept whole on SQLite): text longer than its column. A NUL byte
/// is valid UTF-8, but PostgreSQL cannot store it, and the PHP package's driver cuts a string there: two source ids
/// or parties that differ only after it would become one.
pub(crate) fn assert_storable(value: &str, what: &str, max: Option<usize>) -> Result<()> {
    if value.contains('\0') {
        return Err(Error::InvalidArgument(format!("{what} contains a NUL byte.")));
    }
    if let Some(max) = max
        && value.chars().count() > max
    {
        return Err(Error::InvalidArgument(format!("{what} has at most {max} characters.")));
    }
    Ok(())
}

/// Without the white space PHP's `trim()` takes off, and no other: descriptions are stored trimmed, by both packages alike.
pub(crate) fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0b'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_counts_characters_and_a_nul_byte_is_refused() {
        assert!(assert_storable("فاکتور", "A name", Some(6)).is_ok());
        assert!(assert_storable("anything", "A name", None).is_ok());
        for (value, message) in
            [("فاکتورx", "A name has at most 6 characters."), ("a\0b", "A name contains a NUL byte.")]
        {
            match assert_storable(value, "A name", Some(6)) {
                Err(Error::InvalidArgument(m)) => assert_eq!(message, m),
                other => panic!("{value:?} gave {other:?}"),
            }
        }
    }
}
