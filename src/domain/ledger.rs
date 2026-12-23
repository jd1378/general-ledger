//! Ledgers and currencies.

use jiff::Timestamp;
use jiff::civil::Date;

use super::reference::Reference;
use crate::error::{Error, Result};

/// One set of books: a tenant, a company, a branch. The settings that give its rows their meaning are stored on it
/// ([`Config`](crate::Config) only supplies the defaults for a new ledger), so two ledgers can differ and a changed
/// configuration cannot split one ledger's history.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ledger {
    /// A lower-case ULID.
    pub id: String,
    /// For people.
    pub name: String,
    /// The record of the application it belongs to.
    pub owner: Option<Reference>,
    /// The currency the books balance and report in (IAS 21 "functional currency").
    pub base_currency: String,
    /// The IANA timezone that decides what today is.
    pub timezone: String,
    /// The books start: no entry is dated before it.
    pub starts_on: Date,
    /// The name its period calendar is registered under.
    pub calendar: String,
    /// The month its fiscal year starts in, 1 to 12.
    pub fiscal_year_start_month: u8,
    /// The code of its exchange account; `None` means entries cannot mix currencies.
    pub exchange_account: Option<String>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
}

/// A currency a ledger may use. One registry per database, shared by every ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Currency {
    /// 2 to 10 upper-case letters or digits.
    pub code: String,
    /// The decimals of the minor unit amounts are stored in (USD 2, IRR 0, USDT 6). For display: the ledger does no
    /// decimal arithmetic.
    pub decimals: u8,
    /// For people.
    pub name: Option<String>,
}

fn is_code(code: &str) -> bool {
    (2..=10).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Refused before any lookup, so a typo is a malformed argument everywhere.
pub(crate) fn assert_currency_code(code: &str) -> Result<()> {
    if is_code(code) {
        return Ok(());
    }
    Err(Error::InvalidArgument(format!("A currency code is 2-10 upper-case letters or digits (got {code}).")))
}

/// What a new currency must be. The database has the same rules on PostgreSQL only.
pub(crate) fn assert_definable(code: &str, decimals: u8) -> Result<()> {
    if !is_code(code) {
        return Err(Error::InvalidArgument(format!(
            "Currency code must be 2-10 upper-case letters or digits (got {code})."
        )));
    }
    if decimals > 8 {
        return Err(Error::InvalidArgument(
            "Currency decimals must be 0..8: 64-bit amounts must still hold billions of units.".into(),
        ));
    }
    Ok(())
}
