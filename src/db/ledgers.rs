//! `accounting_ledgers`.

use super::{Conn, Row, Val, reference};
use crate::domain::ledger::Ledger;
use crate::error::{Error, Result};

const COLUMNS: &str = "id, name, owner_type, owner_id, base_currency, timezone, starts_on, calendar, \
    fiscal_year_start_month, exchange_account, created_at, updated_at";

fn read(row: &Row) -> Result<Ledger> {
    Ok(Ledger {
        id: row.text("id")?,
        name: row.text("name")?,
        owner: reference(row, "owner_type", "owner_id")?,
        base_currency: row.text("base_currency")?,
        timezone: row.text("timezone")?,
        starts_on: row.date("starts_on")?,
        calendar: row.text("calendar")?,
        fiscal_year_start_month: u8::try_from(row.int("fiscal_year_start_month")?).unwrap_or(0),
        exchange_account: row.opt_text("exchange_account")?,
        created_at: row.opt_time("created_at")?,
        updated_at: row.opt_time("updated_at")?,
    })
}

pub(crate) async fn find(conn: &mut Conn<'_>, id: &str) -> Result<Option<Ledger>> {
    let sql = format!("select {COLUMNS} from accounting_ledgers where id = $1");
    conn.fetch_optional(sql, &[Val::Id(id)]).await?.as_ref().map(read).transpose()
}

/// The ledger as stored. For what would otherwise answer with zeros: a ledger that was purged, or one of another database.
pub(crate) async fn must_exist(conn: &mut Conn<'_>, id: &str) -> Result<Ledger> {
    find(conn, id)
        .await?
        .ok_or_else(|| Error::LedgerNotFound(format!("Ledger {id} is not in this database; it may have been purged.")))
}

pub(crate) async fn all(conn: &mut Conn<'_>) -> Result<Vec<Ledger>> {
    let sql = format!("select {COLUMNS} from accounting_ledgers order by id");
    conn.fetch_all(sql, &[]).await?.iter().map(read).collect()
}

fn found(row: Option<Row>, id: &str) -> Result<Ledger> {
    row.as_ref()
        .map(read)
        .transpose()?
        .ok_or_else(|| Error::LedgerNotFound(format!("Ledger {id} does not exist; it may have been purged.")))
}

/// The ledger's current row, share-locked until the transaction ends: every posting holds it, so a close waits for
/// postings in flight and they wait for it.
pub(crate) async fn lock_shared(conn: &mut Conn<'_>, id: &str) -> Result<Ledger> {
    let sql = format!("select {COLUMNS} from accounting_ledgers where id = $1{}", conn.for_share());
    found(conn.fetch_optional(sql, &[Val::Id(id)]).await?, id)
}

/// The ledger's current row, locked as an update of it locks it: no change of another transaction gets lost.
pub(crate) async fn lock_row(conn: &mut Conn<'_>, id: &str) -> Result<Ledger> {
    let sql = format!("select {COLUMNS} from accounting_ledgers where id = $1{}", conn.for_no_key_update());
    found(conn.fetch_optional(sql, &[Val::Id(id)]).await?, id)
}

/// The ledger's current row, locked against every posting until the transaction ends: closes, reopens, revaluation, the
/// year-end close, a purge and a change of its settings.
pub(crate) async fn lock_exclusive(conn: &mut Conn<'_>, id: &str) -> Result<Ledger> {
    let sql = format!("select {COLUMNS} from accounting_ledgers where id = $1{}", conn.for_update());
    found(conn.fetch_optional(sql, &[Val::Id(id)]).await?, id)
}

/// A new version of the ledger's row, not only a lock: a REPEATABLE READ posting whose snapshot predates this
/// transaction then fails to serialize on its ledger lock instead of missing what was written here.
pub(crate) async fn touch(conn: &mut Conn<'_>, id: &str) -> Result<()> {
    conn.execute("update accounting_ledgers set name = name where id = $1", &[Val::Id(id)]).await?;
    Ok(())
}

fn values<'a>(ledger: &'a Ledger, now: jiff::Timestamp) -> [Val<'a>; 11] {
    [
        Val::Id(&ledger.id),
        Val::Text(&ledger.name),
        Val::OptText(ledger.owner.as_ref().map(|o| o.kind.as_str())),
        Val::OptText(ledger.owner.as_ref().map(|o| o.id.as_str())),
        Val::Text(&ledger.base_currency),
        Val::Text(&ledger.timezone),
        Val::Date(ledger.starts_on),
        Val::Text(&ledger.calendar),
        Val::Int(ledger.fiscal_year_start_month.into()),
        Val::OptText(ledger.exchange_account.as_deref()),
        Val::Seconds(now),
    ]
}

pub(crate) async fn insert(conn: &mut Conn<'_>, ledger: &Ledger, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "insert into accounting_ledgers (id, name, owner_type, owner_id, base_currency, timezone, starts_on, calendar, \
         fiscal_year_start_month, exchange_account, created_at, updated_at) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)",
        &values(ledger, now),
    )
    .await?;
    Ok(())
}

/// Writes the name and the owner only. The caller holds the lock of the row.
pub(crate) async fn update_labels(conn: &mut Conn<'_>, ledger: &Ledger, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "update accounting_ledgers set name = $2, owner_type = $3, owner_id = $4, updated_at = $5 where id = $1",
        &[
            Val::Id(&ledger.id),
            Val::Text(&ledger.name),
            Val::OptText(ledger.owner.as_ref().map(|o| o.kind.as_str())),
            Val::OptText(ledger.owner.as_ref().map(|o| o.id.as_str())),
            Val::Seconds(now),
        ],
    )
    .await?;
    Ok(())
}

/// Writes every column that may change. The caller holds the exclusive lock.
pub(crate) async fn update(conn: &mut Conn<'_>, ledger: &Ledger, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "update accounting_ledgers set name = $2, owner_type = $3, owner_id = $4, base_currency = $5, timezone = $6, \
         starts_on = $7, calendar = $8, fiscal_year_start_month = $9, exchange_account = $10, updated_at = $11 where id = $1",
        &values(ledger, now),
    )
    .await?;
    Ok(())
}

/// Deletes the ledger and every row of it. The caller holds the exclusive lock.
pub(crate) async fn purge(conn: &mut Conn<'_>, id: &str) -> Result<()> {
    if conn.is_postgres() {
        // Lets the guards pass deletes of this ledger's rows, until the transaction ends. They check at commit that the
        // whole ledger went.
        conn.execute("select set_config('accounting.purge_ledger', $1, true)", &[Val::Text(id)]).await?;
    }
    for sql in [
        "delete from accounting_transfers where ledger_id = $1",
        "delete from accounting_period_balances where period_id in (select id from accounting_periods where ledger_id = $1)",
        "delete from accounting_balance_locks where account_id in (select id from accounting_accounts where ledger_id = $1)",
        // Reversals first: they reference their originals.
        "delete from accounting_entries where ledger_id = $1 and reverses_entry_id is not null",
        "delete from accounting_entries where ledger_id = $1",
        "delete from accounting_periods where ledger_id = $1",
        "delete from accounting_sequences where ledger_id = $1",
        "update accounting_accounts set parent_id = null where ledger_id = $1",
        "delete from accounting_accounts where ledger_id = $1",
        "delete from accounting_ledgers where id = $1",
    ] {
        conn.execute(sql, &[Val::Id(id)]).await?;
    }
    Ok(())
}
