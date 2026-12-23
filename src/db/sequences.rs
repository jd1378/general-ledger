//! `accounting_sequences` and `accounting_balance_locks`: rows that are locks as much as values.

use super::{Conn, Val};
use crate::error::Result;

/// The next number of a counter, taken under its row lock: whoever wants the next one waits for this transaction.
pub(crate) async fn take(conn: &mut Conn<'_>, ledger_id: &str, series: &str, scope: &str) -> Result<i64> {
    // One upsert that always writes (and so locks) the row: never a silent skip. Under REPEATABLE READ a counter row
    // committed after this snapshot raises a serialization failure (retry) instead of being invisible.
    let row = conn
        .fetch_one(
            "insert into accounting_sequences (ledger_id, series, scope, next_value) values ($1, $2, $3, 2) \
             on conflict (ledger_id, series, scope) do update set next_value = accounting_sequences.next_value + 1 \
             returning next_value",
            &[Val::Id(ledger_id), Val::Text(series), Val::Text(scope)],
        )
        .await?;
    Ok(row.int("next_value")? - 1)
}

/// The number a counter gives out next, or `None` for a counter not used yet. Takes no lock.
pub(crate) async fn next_value(conn: &mut Conn<'_>, ledger_id: &str, series: &str, scope: &str) -> Result<Option<i64>> {
    conn.fetch_optional(
        "select next_value from accounting_sequences where ledger_id = $1 and series = $2 and scope = $3",
        &[Val::Id(ledger_id), Val::Text(series), Val::Text(scope)],
    )
    .await?
    .map(|row| row.int("next_value"))
    .transpose()
}

/// Whether any scope of the series was used.
pub(crate) async fn series_exists(conn: &mut Conn<'_>, ledger_id: &str, series: &str) -> Result<bool> {
    conn.exists(
        "select 1 as found from accounting_sequences where ledger_id = $1 and series = $2 limit 1",
        &[Val::Id(ledger_id), Val::Text(series)],
    )
    .await
}

/// The series that have a counter in this scope.
pub(crate) async fn series_of(conn: &mut Conn<'_>, ledger_id: &str, scope: &str) -> Result<Vec<String>> {
    conn.fetch_all(
        "select series from accounting_sequences where ledger_id = $1 and scope = $2",
        &[Val::Id(ledger_id), Val::Text(scope)],
    )
    .await?
    .iter()
    .map(|row| row.text("series"))
    .collect()
}

/// Locks one `never_negative` balance until the transaction ends.
///
/// One upsert that always writes the row. `on conflict do nothing` takes no lock on a row that exists, and `select ... for
/// update` finds none that does not exist yet. And under REPEATABLE READ a concurrent withdrawal that committed after this
/// snapshot (even the one that created the row) makes it fail with a serialization error (retry) instead of letting the
/// check after it read a stale balance.
pub(crate) async fn lock_balance(conn: &mut Conn<'_>, account_id: &str, currency: &str, party_key: &str) -> Result<()> {
    conn.execute(
        "insert into accounting_balance_locks (account_id, currency, party_key, version) values ($1, $2, $3, 1) \
         on conflict (account_id, currency, party_key) do update set version = accounting_balance_locks.version + 1",
        &[Val::Id(account_id), Val::Text(currency), Val::Text(party_key)],
    )
    .await?;
    Ok(())
}
