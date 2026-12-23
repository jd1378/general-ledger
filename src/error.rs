//! Everything that can go wrong, in one enum.

use std::fmt;

use jiff::civil::Date;

use crate::Reference;
use crate::domain::text::OneLine;

/// The result of every call.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A refusal, a malformed argument, a configuration error or a database error.
///
/// The messages are for logs and developers, not for end users: they name entries, source documents, parties, account
/// codes and amounts. Match on the variant and write your own text for people. Printed, a message is one line of limited
/// length, whatever an id in it contains.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The entry breaks a posting rule: unbalanced, an unknown, group or archived account, a wrong currency, a missing or
    /// stray party, a sum past 64 bits, a hold or year that cannot end this way...
    InvalidEntry(String),
    /// An ordinary posting would take a `never_negative` balance below zero.
    InsufficientBalance(Box<InsufficientBalance>),
    /// The date is inside or behind a closed period, or before the books start.
    PeriodClosed(String),
    /// The period cannot be closed or reopened now.
    PeriodNotClosable(String),
    /// The ledger's row is gone: it was purged, possibly while this call waited for its lock.
    LedgerNotFound(String),
    /// The same source and purpose was posted before with different lines (as written: direction, account, currency,
    /// amounts, party, exchange results, adjusting flag; not the date, texts, meta or actor). That is not a retry but a
    /// bug in the caller, so it is refused rather than answered with the old entry as if it had been written.
    IdempotencyConflict(String),
    /// The entry cannot be reversed, or not in this way.
    CannotReverse(String),
    /// The record, or this part of it, never changes.
    ImmutableRecord(String),
    /// A malformed argument: a programming error, not a refusal of the books.
    InvalidArgument(String),
    /// The call was made in a way that cannot be safe: the wrong isolation level, a number outside a transaction,
    /// SQLite without foreign keys, a half-installed schema.
    Configuration(String),
    /// A sum read from the database does not fit 64 bits.
    Overflow(String),
    /// The database refused or failed. See [`Error::is_retryable`].
    Database(sqlx::Error),
}

/// Which balance an entry would have taken below zero, and how far.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InsufficientBalance {
    /// The account's code.
    pub account_code: String,
    /// The currency of the balance.
    pub currency: String,
    /// Whose balance it is; `None` for the rows without a party.
    pub party: Option<Reference>,
    /// The lowest running balance from `date` on, with the refused entry, in natural units. What is available on that
    /// date is the entry's amount plus this figure, not `balance()`, which counts future-dated rows too.
    pub lowest: i64,
    /// The refused entry's date.
    pub date: Date,
}

impl fmt::Display for InsufficientBalance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Account {}", self.account_code)?;
        if let Some(party) = &self.party {
            write!(f, " for {}:{}", party.kind, party.id)?;
        }
        write!(f, " would go to {} {} on or after {}; it may not go below zero.", self.lowest, self.currency, self.date)
    }
}

impl Error {
    /// Whether running the whole transaction again may succeed: a serialization failure (SQLSTATE 40001), a deadlock
    /// (40P01), a `lock_timeout` that ran out (55P03) or a busy or locked SQLite database. Start again from `BEGIN`; the failed transaction is lost.
    ///
    /// Under REPEATABLE READ a unique violation is worth a retry too (another transaction posted the same key and this
    /// snapshot cannot see it): see [`Error::is_unique_violation`].
    pub fn is_retryable(&self) -> bool {
        let Self::Database(sqlx::Error::Database(e)) = self else {
            return false;
        };
        match e.code().as_deref() {
            Some("40001" | "40P01" | "55P03") => true,
            // SQLITE_BUSY, SQLITE_LOCKED and their extended codes (the low byte is the primary code).
            Some(code) => is_sqlite(e.as_ref()) && code.parse::<u32>().is_ok_and(|c| matches!(c & 0xff, 5 | 6)),
            None => false,
        }
    }

    /// Whether a unique key was violated.
    pub fn is_unique_violation(&self) -> bool {
        matches!(self, Self::Database(sqlx::Error::Database(e)) if e.is_unique_violation())
    }

    /// Whether the books refused the operation, as opposed to a malformed argument, a configuration error, an overflow
    /// on read or a database error.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::InvalidEntry(_)
                | Self::InsufficientBalance(_)
                | Self::PeriodClosed(_)
                | Self::PeriodNotClosable(_)
                | Self::LedgerNotFound(_)
                | Self::IdempotencyConflict(_)
                | Self::CannotReverse(_)
                | Self::ImmutableRecord(_)
        )
    }
}

#[cfg(feature = "sqlite")]
fn is_sqlite(e: &dyn sqlx::error::DatabaseError) -> bool {
    e.try_downcast_ref::<sqlx::sqlite::SqliteError>().is_some()
}

#[cfg(not(feature = "sqlite"))]
fn is_sqlite(_: &dyn sqlx::error::DatabaseError) -> bool {
    false
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEntry(m)
            | Self::PeriodClosed(m)
            | Self::PeriodNotClosable(m)
            | Self::LedgerNotFound(m)
            | Self::IdempotencyConflict(m)
            | Self::CannotReverse(m)
            | Self::ImmutableRecord(m)
            | Self::InvalidArgument(m)
            | Self::Configuration(m)
            | Self::Overflow(m) => write!(f, "{}", OneLine(m)),
            Self::InsufficientBalance(e) => write!(f, "{}", OneLine(e)),
            Self::Database(e) => write!(f, "Database error: {}", OneLine(e)),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        match &e {
            // SQLite stops adding at 64 bits; PostgreSQL answers with a numeric that `ints::from_db` refuses.
            sqlx::Error::Database(d) if d.message() == "integer overflow" && is_sqlite(d.as_ref()) => {
                Self::Overflow("Accounting sum does not fit a 64-bit integer.".into())
            }
            _ => Self::Database(e),
        }
    }
}
