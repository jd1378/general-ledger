//! `accounting_periods` and `accounting_period_balances`.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::Date;

use super::{Conn, Row, Val, reference, unreadable};
use crate::domain::period::{Certificate, Period, PeriodStatus, PeriodTotal};
use crate::domain::reference::Reference;
use crate::error::Result;

const COLUMNS: &str = "id, ledger_id, key, fiscal_year, starts_on, ends_before, status, soft_closed_at, \
    soft_closed_by_type, soft_closed_by_id, reopened_at, reopened_by_type, reopened_by_id, closed_at, closed_by_type, \
    closed_by_id, entry_count, checksum, created_at";

fn status(row: &Row) -> Result<PeriodStatus> {
    let status = row.text("status")?;
    PeriodStatus::from_stored(&status).ok_or_else(|| unreadable("period status", &status))
}

fn read(row: &Row) -> Result<Period> {
    Ok(Period {
        id: row.text("id")?,
        ledger_id: row.text("ledger_id")?,
        key: row.text("key")?,
        fiscal_year: row.text("fiscal_year")?,
        starts_on: row.date("starts_on")?,
        ends_before: row.date("ends_before")?,
        status: status(row)?,
        soft_closed_at: row.opt_time("soft_closed_at")?,
        soft_closed_by: reference(row, "soft_closed_by_type", "soft_closed_by_id")?,
        reopened_at: row.opt_time("reopened_at")?,
        reopened_by: reference(row, "reopened_by_type", "reopened_by_id")?,
        closed_at: row.opt_time("closed_at")?,
        closed_by: reference(row, "closed_by_type", "closed_by_id")?,
        entry_count: row.opt_int("entry_count")?,
        checksum: row.opt_text("checksum")?,
        created_at: row.opt_time("created_at")?,
    })
}

pub(crate) async fn find(conn: &mut Conn<'_>, ledger_id: &str, key: &str) -> Result<Option<Period>> {
    let sql = format!("select {COLUMNS} from accounting_periods where ledger_id = $1 and key = $2");
    conn.fetch_optional(sql, &[Val::Id(ledger_id), Val::Text(key)]).await?.as_ref().map(read).transpose()
}

/// The period as stored now: on PostgreSQL the guard stamps the times.
pub(crate) async fn refresh(conn: &mut Conn<'_>, id: &str) -> Result<Period> {
    let sql = format!("select {COLUMNS} from accounting_periods where id = $1");
    read(&conn.fetch_one(sql, &[Val::Id(id)]).await?)
}

/// Every period row of the ledger, by date.
pub(crate) async fn all(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<Period>> {
    let sql = format!("select {COLUMNS} from accounting_periods where ledger_id = $1 order by starts_on");
    conn.fetch_all(sql, &[Val::Id(ledger_id)]).await?.iter().map(read).collect()
}

/// A period row as it is created: open, with no close on record.
pub(crate) struct NewPeriod<'a> {
    pub(crate) id: &'a str,
    pub(crate) ledger_id: &'a str,
    pub(crate) key: &'a str,
    pub(crate) fiscal_year: &'a str,
    pub(crate) starts_on: Date,
    pub(crate) ends_before: Date,
    pub(crate) created_at: Timestamp,
}

/// Two postings may need a new period at once: the row of the first stays.
pub(crate) async fn insert_if_missing(conn: &mut Conn<'_>, period: &NewPeriod<'_>) -> Result<()> {
    conn.execute(
        "insert into accounting_periods (id, ledger_id, key, fiscal_year, starts_on, ends_before, status, created_at) \
         values ($1, $2, $3, $4, $5, $6, 'open', $7) on conflict do nothing",
        &[
            Val::Id(period.id),
            Val::Id(period.ledger_id),
            Val::Text(period.key),
            Val::Text(period.fiscal_year),
            Val::Date(period.starts_on),
            Val::Date(period.ends_before),
            Val::Time(period.created_at),
        ],
    )
    .await?;
    Ok(())
}

/// How far the books are closed: exclusive end dates, `None` when nothing is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Watermarks {
    /// Of the latest hard-closed period.
    pub(crate) closed: Option<Date>,
    /// Of the latest soft- or hard-closed one.
    pub(crate) locked: Option<Date>,
}

pub(crate) async fn watermarks(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Watermarks> {
    let row = conn
        .fetch_one(
            "select max(case when status = 'closed' then ends_before end) as closed, max(ends_before) as locked \
             from accounting_periods where ledger_id = $1 and status in ('soft_closed', 'closed')",
            &[Val::Id(ledger_id)],
        )
        .await?;
    Ok(Watermarks { closed: row.opt_date("closed")?, locked: row.opt_date("locked")? })
}

pub(crate) async fn any(conn: &mut Conn<'_>, ledger_id: &str) -> Result<bool> {
    conn.exists("select 1 as found from accounting_periods where ledger_id = $1 limit 1", &[Val::Id(ledger_id)]).await
}

pub(crate) async fn any_closed(conn: &mut Conn<'_>, ledger_id: &str) -> Result<bool> {
    conn.exists(
        "select 1 as found from accounting_periods where ledger_id = $1 and status = 'closed' limit 1",
        &[Val::Id(ledger_id)],
    )
    .await
}

/// The ids of the soft-closed periods that start on `start` or later.
pub(crate) async fn soft_closed_from(conn: &mut Conn<'_>, ledger_id: &str, start: Date) -> Result<Vec<String>> {
    conn.fetch_all(
        "select id from accounting_periods where ledger_id = $1 and status = 'soft_closed' and starts_on >= $2",
        &[Val::Id(ledger_id), Val::Date(start)],
    )
    .await?
    .iter()
    .map(|row| row.text("id"))
    .collect()
}

/// The status of the periods that overlap `[from, before)`, by key.
pub(crate) async fn statuses(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    from: Date,
    before: Date,
) -> Result<BTreeMap<String, PeriodStatus>> {
    conn.fetch_all(
        "select key, status from accounting_periods where ledger_id = $1 and starts_on < $2 and ends_before > $3",
        &[Val::Id(ledger_id), Val::Date(before), Val::Date(from)],
    )
    .await?
    .iter()
    .map(|row| Ok((row.text("key")?, status(row)?)))
    .collect()
}

/// The fiscal years that have a period starting before `day`.
pub(crate) async fn fiscal_years_before(conn: &mut Conn<'_>, ledger_id: &str, day: Date) -> Result<Vec<String>> {
    conn.fetch_all(
        "select distinct fiscal_year from accounting_periods where ledger_id = $1 and starts_on < $2",
        &[Val::Id(ledger_id), Val::Date(day)],
    )
    .await?
    .iter()
    .map(|row| row.text("fiscal_year"))
    .collect()
}

fn actor<'a>(actor: Option<&'a Reference>) -> [Val<'a>; 2] {
    [Val::OptText(actor.map(|a| a.kind.as_str())), Val::OptText(actor.map(|a| a.id.as_str()))]
}

pub(crate) async fn soft_close(conn: &mut Conn<'_>, id: &str, now: Timestamp, by: Option<&Reference>) -> Result<()> {
    let [kind, key] = actor(by);
    conn.execute(
        "update accounting_periods set status = 'soft_closed', soft_closed_at = $2, soft_closed_by_type = $3, \
         soft_closed_by_id = $4 where id = $1",
        &[Val::Id(id), Val::Time(now), kind, key],
    )
    .await?;
    Ok(())
}

/// The soft close stays on record next to the reopen.
pub(crate) async fn reopen(conn: &mut Conn<'_>, ids: &[String], now: Timestamp, by: Option<&Reference>) -> Result<()> {
    let [kind, key] = actor(by);
    let sql = format!(
        "update accounting_periods set status = 'open', reopened_at = $2, reopened_by_type = $3, reopened_by_id = $4 where {}",
        conn.any("id", 1)
    );
    conn.execute(sql, &[Val::Ids(ids), Val::Time(now), kind, key]).await?;
    Ok(())
}

pub(crate) async fn hard_close(
    conn: &mut Conn<'_>,
    id: &str,
    now: Timestamp,
    by: Option<&Reference>,
    entry_count: i64,
    checksum: &str,
) -> Result<()> {
    let [kind, key] = actor(by);
    conn.execute(
        "update accounting_periods set status = 'closed', closed_at = $2, closed_by_type = $3, closed_by_id = $4, \
         entry_count = $5, checksum = $6 where id = $1",
        &[Val::Id(id), Val::Time(now), kind, key, Val::Int(entry_count), Val::Text(checksum)],
    )
    .await?;
    Ok(())
}

/// Per account, currency and party: what the period's transfers sum to.
const LIVE_TOTALS: &str = "select s.account_id as account_id, s.currency as currency, \
      case when s.party_id is null then '' else s.party_type || ':' || s.party_id end as party_key, \
      coalesce(sum(s.amount), 0) as net_amount, \
      coalesce(sum(case when s.base_amount > 0 then s.base_amount else 0 end), 0) as base_debit, \
      coalesce(sum(case when s.base_amount < 0 then -s.base_amount else 0 end), 0) as base_credit \
    from accounting_transfer_sides s join accounting_entries e on e.id = s.entry_id \
    where e.period_id = $1 group by s.account_id, s.currency, s.party_type, s.party_id";

/// Replaces the period's certificate rows with what it holds now. Written by the database from the totals the
/// certificate is hashed over, never held in memory.
pub(crate) async fn write_certificate_rows(conn: &mut Conn<'_>, period_id: &str) -> Result<()> {
    // Rows a raw writer left in a period that is not closed yet are no certificate. Looked for first: PostgreSQL asks for
    // the DELETE privilege even when no row matches, and the application's role has none.
    let id = [Val::Id(period_id)];
    if conn.exists("select 1 as found from accounting_period_balances where period_id = $1 limit 1", &id).await? {
        conn.execute("delete from accounting_period_balances where period_id = $1", &id).await?;
    }
    let sql = format!(
        "insert into accounting_period_balances (period_id, account_id, currency, party_key, net_amount, base_debit, base_credit) \
         select $1, t.account_id, t.currency, t.party_key, t.net_amount, t.base_debit, t.base_credit from ({LIVE_TOTALS}) t"
    );
    conn.execute(sql, &id).await?;
    Ok(())
}

pub(crate) async fn count_entries(conn: &mut Conn<'_>, period_id: &str) -> Result<i64> {
    conn.fetch_one("select count(*) as n from accounting_entries where period_id = $1", &[Val::Id(period_id)])
        .await?
        .int("n")
}

/// The certificate over the rows as stored.
pub(crate) async fn stored_certificate(conn: &mut Conn<'_>, period_id: &str, entry_count: i64) -> Result<String> {
    let source = "select account_id, currency, party_key, net_amount, base_debit, base_credit \
                  from accounting_period_balances where period_id = $1";
    certificate(conn, source, period_id, entry_count).await
}

/// The entry count and certificate of what the period's entries sum to now: the same totals a hard close stores, so the
/// two cannot drift.
pub(crate) async fn live_certificate(conn: &mut Conn<'_>, period_id: &str) -> Result<(i64, String)> {
    let entry_count = count_entries(conn, period_id).await?;
    Ok((entry_count, certificate(conn, LIVE_TOTALS, period_id, entry_count).await?))
}

async fn certificate(conn: &mut Conn<'_>, source: &str, period_id: &str, entry_count: i64) -> Result<String> {
    let c = conn.byte_order();
    let sql = format!(
        "select t.account_id, t.currency, t.party_key, cast(t.net_amount as text) as net_amount, \
         cast(t.base_debit as text) as base_debit, cast(t.base_credit as text) as base_credit \
         from ({source}) t order by t.account_id{c}, t.currency{c}, t.party_key{c}"
    );
    let mut hash = Certificate::new(entry_count);
    conn.for_each(sql, &[Val::Id(period_id)], |row| {
        hash.add(&PeriodTotal {
            account_id: row.text("account_id")?,
            currency: row.text("currency")?,
            // NULL when a raw write gave a party an id but no type; another check reports that row.
            party_key: row.opt_text("party_key")?.unwrap_or_default(),
            net_amount: row.sum("net_amount")?,
            base_debit: row.sum("base_debit")?,
            base_credit: row.sum("base_credit")?,
        });
        Ok(())
    })
    .await?;
    Ok(hash.checksum())
}

/// The index of the first of `year_ends` (ascending exclusive dates) at which a revenue or expense balance, per account,
/// currency and party, is not zero; `None` if there is none. One pass over the rows from `from` on, bucketed by year.
pub(crate) async fn first_unbalanced_year_end(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    from: Option<Date>,
    year_ends: &[Date],
) -> Result<Option<usize>> {
    let Some(last) = year_ends.last() else {
        return Ok(None);
    };
    let accounts: Vec<String> = conn
        .fetch_all(
            "select id from accounting_accounts where ledger_id = $1 and type in ('revenue', 'expense')",
            &[Val::Id(ledger_id)],
        )
        .await?
        .iter()
        .map(|row| row.text("id"))
        .collect::<Result<_>>()?;
    if accounts.is_empty() {
        return Ok(None);
    }
    // The accounts are named, so the per-account indexes serve the scan.
    let mut args = vec![Val::Id(ledger_id), Val::Ids(&accounts), Val::Date(*last)];
    let mut since = String::new();
    if let Some(from) = from {
        args.push(Val::Date(from));
        since = format!(" and s.entry_date >= ${}", args.len());
    }
    let mut bucket = String::new();
    for (i, end) in year_ends.iter().enumerate() {
        args.push(Val::Date(*end));
        bucket.push_str(&format!(" when s.entry_date < ${} then {i}", args.len()));
    }
    // Each balance at the end of each bucket that has rows: a bucket without rows leaves it as the bucket before it did.
    let sql = format!(
        "select min(b.bucket) as bucket from ( \
           select r.bucket, sum(sum(r.base_amount)) over (partition by r.account_id, r.currency, r.party_type, r.party_id order by r.bucket) as balance \
           from (select s.account_id, s.currency, s.party_type, s.party_id, case{bucket} end as bucket, s.base_amount \
                 from accounting_transfer_sides s where s.ledger_id = $1 and {} and s.entry_date < $3{since}) r \
           group by r.account_id, r.currency, r.party_type, r.party_id, r.bucket) b \
         where b.balance <> 0",
        conn.any("s.account_id", 2)
    );
    let first = conn.fetch_one(sql, &args).await?.opt_int("bucket")?;
    Ok(first.and_then(|i| usize::try_from(i).ok()))
}
