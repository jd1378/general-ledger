//! Gapless counters. A number is taken under a row lock inside the caller's transaction, so it is used if and only if that
//! transaction commits: a rollback gives it back. The price: writers of one (ledger, series, scope) wait for each other on
//! that row until they commit.

use super::accounting::Accounting;
use crate::db::{Conn, ledgers, sequences};
use crate::domain::ledger::Ledger;
use crate::domain::text;
use crate::error::{Error, Result};

/// Put before a series in the counters that number the journal. No other series has a `-`, so a counter says by its name
/// whether it numbers entries or the application's documents. Alone, it is the counter a fiscal year's first postings
/// wait for each other on.
pub(crate) const JOURNAL: &str = "-";

impl Accounting {
    /// A gapless number for your own documents, from 1 in each `scope` of a `series`. Call it inside the transaction that
    /// saves the document: outside one it is refused, since gaps would appear.
    ///
    /// The series of the entry numbers ([`Config::numbering_series`](crate::Config::numbering_series), and any series the
    /// ledger's entries were numbered in) is the ledger's own and refused: a number taken there would leave a gap in the
    /// journal for good.
    pub async fn next_number(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        series: &str,
        scope: &str,
    ) -> Result<i64> {
        let mut conn = conn.into();
        assert_series(series)?;
        text::assert_storable(series, "A series", Some(32))?;
        text::assert_storable(scope, "A scope", Some(32))?;
        if series == self.config().numbering_series
            || sequences::series_exists(&mut conn, &ledger.id, &format!("{JOURNAL}{series}")).await?
        {
            return Err(Error::InvalidArgument(format!(
                "Series {series} numbers journal entries; use another series for your documents."
            )));
        }
        if !conn.is_in_transaction() {
            return Err(Error::Configuration(
                "Allocate a sequence number inside the transaction that uses it, or gaps appear.".into(),
            ));
        }
        conn.assert_transaction_alive().await?;
        // Before the counter, in the lock order; a purge is waited for, then named.
        ledgers::lock_shared(&mut conn, &ledger.id).await?;
        sequences::take(&mut conn, &ledger.id, series, scope).await
    }
}

/// "INV-2026-000042" for series INV, scope 2026 and number 42. The series has no `-`, so the text names one counter.
pub fn format_number(series: &str, scope: &str, number: i64) -> Result<String> {
    assert_series(series)?;
    Ok(format!("{series}-{scope}-{number:06}"))
}

/// `-` separates the parts of a formatted number: in a series it would make ("A-1", "2") and ("A", "1-2") print alike. No
/// database column takes a NUL byte unharmed.
pub(super) fn assert_series(series: &str) -> Result<()> {
    if series.is_empty() || series.contains('-') {
        return Err(Error::InvalidArgument(format!("A series is non-empty and has no '-' (got '{series}').")));
    }
    text::assert_storable(series, "A series", None)
}
