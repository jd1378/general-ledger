//! Checks on text before it is stored.

use std::fmt::{self, Write as _};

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

/// Prints text that may hold what a user chose (a party's key, an account code) as one line of a log: control characters
/// escaped, so it cannot pass for a line of its own, and cut after [`LONGEST_LINE`](Self::LONGEST_LINE) characters.
pub(crate) struct OneLine<T>(pub(crate) T);

impl<T> OneLine<T> {
    const LONGEST_LINE: usize = 4_000;
}

impl<T: fmt::Display> fmt::Display for OneLine<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.0.to_string();
        let mut chars = text.chars();
        for c in chars.by_ref().take(Self::LONGEST_LINE) {
            if c.is_control() { write!(f, "{}", c.escape_default())? } else { f.write_char(c)? }
        }
        if chars.next().is_some() { f.write_str("...") } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_printed_message_is_one_line_of_limited_length() {
        assert_eq!("کاربر 7\\nINFO \\u{1b}[2J", OneLine("کاربر 7\nINFO \x1b[2J").to_string());
        assert_eq!("é".repeat(4_000), OneLine("é".repeat(4_000)).to_string());
        assert_eq!("é".repeat(4_000) + "...", OneLine("é".repeat(4_001)).to_string());
    }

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
