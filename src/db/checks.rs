//! The reads behind the invariants. They read raw values, never the models: a row the models refuse to read is what a
//! check has to report.
//!
//! Every list is cut at [`LIMIT`]: one more than a check lists, so it can say that it stopped.

use std::collections::HashMap;

use jiff::civil::Date;
use sqlx::Connection as _;

use super::{Conn, Row, Tx, Val};
use crate::domain::breach::Breach;
use crate::domain::entry::{FISCAL_YEAR_SOURCE, HOLD_END_PURPOSE, HOLD_PURPOSE, REVALUATION_SOURCE};
use crate::domain::ints;
use crate::domain::pairer::TransferKind;
use crate::error::Result;

const LIMIT: usize = Breach::LIST_LIMIT + 1;

/// `'a', 'b'`: only ever given this crate's own constants.
fn quoted(values: impl IntoIterator<Item = &'static str>) -> String {
    values.into_iter().map(|v| format!("'{v}'")).collect::<Vec<_>>().join(", ")
}

/// A transaction, or a savepoint inside the caller's, for reading. On SQLite it takes no write lock, unlike
/// [`Conn::begin`]: a long check does not hold up postings.
pub(crate) async fn begin_reading<'t>(conn: &'t mut Conn<'_>) -> Result<Tx<'t>> {
    Ok(match conn {
        #[cfg(feature = "postgres")]
        Conn::Postgres(c) => Tx::Postgres(c.begin().await?),
        #[cfg(feature = "sqlite")]
        Conn::Sqlite(c) => Tx::Sqlite(c.begin().await?),
    })
}

/// Makes the transaction, before its first query, read one snapshot. SQLite's reads one by itself.
pub(crate) async fn read_one_snapshot(conn: &mut Conn<'_>) -> Result<()> {
    if conn.is_postgres() {
        conn.execute("set transaction isolation level repeatable read, read only", &[]).await?;
    }
    Ok(())
}

/// Ledgers whose row is gone while accounts or periods of theirs are still there. Foreign keys refuse that: only a bypass
/// leaves one. Every entry needs a period and every transfer its accounts, so these two small tables are enough to notice.
pub(crate) async fn lost_ledgers(conn: &mut Conn<'_>) -> Result<Vec<String>> {
    let lost = |table: &str| {
        format!(
            "select t.ledger_id as id from {table} t
             where not exists (select 1 from accounting_ledgers l where l.id = t.ledger_id)"
        )
    };
    let sql = format!("{} union {} limit {LIMIT}", lost("accounting_accounts"), lost("accounting_periods"));
    ids(conn, sql, &[]).await
}

/// The ids of the next ledgers after `after`, at most 100.
pub(crate) async fn ledger_ids(conn: &mut Conn<'_>, after: &str) -> Result<Vec<String>> {
    ids(conn, "select id from accounting_ledgers where id > $1 order by id limit 100".to_owned(), &[Val::Text(after)])
        .await
}

async fn ids(conn: &mut Conn<'_>, sql: String, args: &[Val<'_>]) -> Result<Vec<String>> {
    conn.fetch_all(sql, args).await?.iter().map(|row| row.text("id")).collect()
}

async fn list<T>(
    conn: &mut Conn<'_>,
    sql: String,
    args: &[Val<'_>],
    read: impl Fn(&Row) -> Result<T>,
) -> Result<Vec<T>> {
    conn.fetch_all(sql, args).await?.iter().map(read).collect()
}

/// An entry whose transfers are not the ones it declares.
pub(crate) struct IncompleteEntry {
    pub(crate) id: String,
    pub(crate) declared: i64,
    pub(crate) transfers: i64,
}

pub(crate) async fn incomplete_entries(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<IncompleteEntry>> {
    let sql = format!(
        "select e.id, e.transfer_count as declared, count(t.id) as n from accounting_entries e
         left join accounting_transfers t on t.entry_id = e.id and t.ledger_id = e.ledger_id where e.ledger_id = $1
         group by e.id, e.transfer_count
         having count(t.id) <> e.transfer_count or e.transfer_count < 1 or min(t.seq) < 1 or max(t.seq) > e.transfer_count
         limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id)], |row| {
        Ok(IncompleteEntry { id: row.text("id")?, declared: row.int("declared")?, transfers: row.int("n")? })
    })
    .await
}

pub(crate) async fn malformed_transfers(conn: &mut Conn<'_>, ledger_id: &str, base_currency: &str) -> Result<Vec<i64>> {
    // SQLite keeps 10.5 in an integer column.
    let fractions =
        if conn.is_postgres() { "" } else { " or typeof(t.amount) <> 'integer' or typeof(t.base_amount) <> 'integer'" };
    let kinds = quoted(TransferKind::ALL.map(TransferKind::as_str));
    let sql = format!(
        "select t.id from accounting_transfers t where t.ledger_id = $1 and (t.amount < 0 or t.base_amount < 0
           or (t.amount = 0 and t.base_amount = 0) or t.base_currency <> $2
           or (t.currency = t.base_currency and t.amount <> t.base_amount)
           or (t.debit_party_type is null) <> (t.debit_party_id is null)
           or (t.credit_party_type is null) <> (t.credit_party_id is null)
           or (t.debit_account_id = t.credit_account_id
             and coalesce(t.debit_party_type, '') = coalesce(t.credit_party_type, '')
             and coalesce(t.debit_party_id, '') = coalesce(t.credit_party_id, '')){fractions}
           or t.kind not in ({kinds})) limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id), Val::Text(base_currency)], |row| row.int("id")).await
}

/// What the sides view sums to in one currency.
pub(crate) struct CurrencySum {
    pub(crate) currency: String,
    pub(crate) amount: i64,
    pub(crate) base: i64,
}

pub(crate) async fn currency_sums(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<CurrencySum>> {
    let sql = "select currency, cast(sum(amount) as text) as amount, cast(sum(base_amount) as text) as base
               from accounting_transfer_sides where ledger_id = $1 group by currency";
    list(conn, sql.to_owned(), &[Val::Id(ledger_id)], |row| {
        Ok(CurrencySum { currency: row.text("currency")?, amount: row.sum("amount")?, base: row.sum("base")? })
    })
    .await
}

/// The (id, code) of accounts with an unknown type or parties rule, or revaluable without being an asset or liability.
pub(crate) async fn invalid_accounts(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<(String, String)>> {
    let sql = format!(
        "select id, code from accounting_accounts where ledger_id = $1
           and (type not in ('asset', 'liability', 'equity', 'revenue', 'expense')
             or parties not in ('none', 'optional', 'required')
             or (revaluable = true and type not in ('asset', 'liability'))) limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id)], |row| Ok((row.text("id")?, row.text("code")?))).await
}

/// One side of a transfer that breaks its account's rules.
pub(crate) struct BadSide {
    pub(crate) transfer_id: i64,
    pub(crate) side: String,
    pub(crate) account_id: String,
}

pub(crate) async fn sides_breaking_account_rules(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    exchange_account: Option<&str>,
) -> Result<Vec<BadSide>> {
    let mut args = vec![Val::Id(ledger_id)];
    let mut direct = "";
    if let Some(code) = exchange_account {
        args.push(Val::Text(code));
        direct = " or (a.code = $2 and s.kind = 'normal')";
    }
    let sql = format!(
        "select s.transfer_id, s.side, s.account_id from accounting_transfer_sides s
         left join accounting_accounts a on a.id = s.account_id left join accounting_entries e on e.id = s.entry_id
         where s.ledger_id = $1 and (a.id is null or e.id is null or a.ledger_id <> s.ledger_id
           or e.ledger_id <> s.ledger_id or e.entry_date <> s.entry_date or a.is_postable = false
           or (a.fixed_currency is not null and a.fixed_currency <> s.currency)
           or (a.parties = 'required' and s.party_id is null) or (a.parties = 'none' and s.party_id is not null){direct})
         limit {LIMIT}"
    );
    list(conn, sql, &args, |row| {
        Ok(BadSide {
            transfer_id: row.int("transfer_id")?,
            side: row.text("side")?,
            account_id: row.text("account_id")?,
        })
    })
    .await
}

/// A period row as stored, whatever its status says. One value that cannot be read does not hide the other rows.
pub(crate) struct StoredPeriod {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) fiscal_year: String,
    /// `None`: no date, or one no calendar here has (on PostgreSQL, past the year 9999).
    pub(crate) starts_on: Option<Date>,
    pub(crate) ends_before: Option<Date>,
    pub(crate) status: String,
    pub(crate) entry_count: Option<i64>,
    pub(crate) checksum: Option<String>,
}

const PERIOD: &str =
    "select p.id, p.key, p.fiscal_year, p.starts_on, p.ends_before, p.status, p.entry_count, p.checksum
     from accounting_periods p where p.ledger_id = $1";

fn stored_period(row: &Row) -> Result<StoredPeriod> {
    Ok(StoredPeriod {
        id: row.text("id")?,
        key: row.text("key")?,
        fiscal_year: row.text("fiscal_year")?,
        starts_on: row.date("starts_on").ok(),
        ends_before: row.date("ends_before").ok(),
        status: row.text("status")?,
        entry_count: row.opt_int("entry_count").unwrap_or(None),
        checksum: row.opt_text("checksum")?,
    })
}

pub(crate) async fn periods(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<StoredPeriod>> {
    list(conn, PERIOD.to_owned(), &[Val::Id(ledger_id)], stored_period).await
}

/// The periods that are closed, or carry a trace of a hard close.
pub(crate) async fn periods_with_a_close(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<StoredPeriod>> {
    let sql = format!(
        "{PERIOD} and (p.status = 'closed' or p.closed_at is not null or p.checksum is not null
           or exists (select 1 from accounting_period_balances b where b.period_id = p.id)) order by p.starts_on"
    );
    list(conn, sql, &[Val::Id(ledger_id)], stored_period).await
}

/// The entries dated outside their period, and those whose period is gone (`true`).
pub(crate) async fn entries_outside_their_period(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<(String, bool)>> {
    let sql = format!(
        "select e.id, p.id as period_id from accounting_entries e left join accounting_periods p on p.id = e.period_id
         where e.ledger_id = $1 and (p.id is null or p.ledger_id <> e.ledger_id or e.entry_date < p.starts_on
           or e.entry_date >= p.ends_before) limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id)], |row| Ok((row.text("id")?, row.opt_text("period_id")?.is_none()))).await
}

/// An entry with the document type of a year-end close or a revaluation.
pub(crate) struct PeriodEndEntry {
    pub(crate) id: String,
    pub(crate) source_type: String,
    pub(crate) source_id: String,
    pub(crate) purpose: String,
    /// `None`: no date, or one no calendar here has.
    pub(crate) entry_date: Option<Date>,
    pub(crate) is_adjustment: bool,
}

/// The next of them after the entry `after`, by id, at most 1,000: a raw write may have given any number that type.
pub(crate) async fn period_end_entries(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    after: &str,
) -> Result<Vec<PeriodEndEntry>> {
    let sql = format!(
        "select id, source_type, source_id, purpose, entry_date, is_adjustment from accounting_entries
         where ledger_id = $1 and source_type in ({}) and id > $2 order by id limit 1000",
        quoted([FISCAL_YEAR_SOURCE, REVALUATION_SOURCE])
    );
    list(conn, sql, &[Val::Id(ledger_id), Val::Text(after)], |row| {
        Ok(PeriodEndEntry {
            id: row.text("id")?,
            source_type: row.text("source_type")?,
            source_id: row.text("source_id")?,
            purpose: row.text("purpose")?,
            entry_date: row.date("entry_date").ok(),
            is_adjustment: row.bool("is_adjustment")?,
        })
    })
    .await
}

pub(crate) async fn entries_before(conn: &mut Conn<'_>, ledger_id: &str, start: Date) -> Result<Vec<String>> {
    let sql = format!("select id from accounting_entries where ledger_id = $1 and entry_date < $2 limit {LIMIT}");
    ids(conn, sql, &[Val::Id(ledger_id), Val::Date(start)]).await
}

pub(crate) async fn entries_with_wrong_reversal_flags(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<String>> {
    let sql = format!(
        "select id from accounting_entries where ledger_id = $1
           and ((reverses_entry_id is null and (is_reversal = true or reversed_is_reversal is not null))
             or (reverses_entry_id is not null
               and (is_reversal = false or reversed_is_reversal is null or reversed_is_reversal = true))) limit {LIMIT}"
    );
    ids(conn, sql, &[Val::Id(ledger_id)]).await
}

/// What can be wrong between a reversal and its original.
#[derive(Clone, Copy)]
pub(crate) enum BadReversal {
    OfAReversal,
    /// Of a year-end close or a hold entry.
    OfAFinalEntry,
    OfAnotherLedger,
    BeforeItsOriginal,
}

pub(crate) async fn bad_reversals(conn: &mut Conn<'_>, ledger_id: &str, what: BadReversal) -> Result<Vec<String>> {
    let final_entry = format!(
        "(o.source_type = '{FISCAL_YEAR_SOURCE}' or o.purpose in ({}))",
        quoted([HOLD_PURPOSE, HOLD_END_PURPOSE])
    );
    let (join, condition) = match what {
        BadReversal::OfAReversal => ("join", "o.reverses_entry_id is not null"),
        BadReversal::OfAFinalEntry => ("join", final_entry.as_str()),
        BadReversal::OfAnotherLedger => ("left join", "r.reverses_entry_id is not null and o.id is null"),
        BadReversal::BeforeItsOriginal => ("join", "r.entry_date < o.entry_date"),
    };
    let same_ledger = if matches!(what, BadReversal::OfAnotherLedger) { " and o.ledger_id = r.ledger_id" } else { "" };
    let sql = format!(
        "select r.id from accounting_entries r {join} accounting_entries o on o.id = r.reverses_entry_id{same_ledger}
         where r.ledger_id = $1 and {condition} limit {LIMIT}"
    );
    ids(conn, sql, &[Val::Id(ledger_id)]).await
}

/// The reversals with rows their original does not mirror, once per such row.
///
/// Each original transfer, sides swapped, counts +1; each reversal transfer counts -1. Any row left over is not mirrored.
pub(crate) async fn unmirrored_reversals(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<String>> {
    // Same ledger: an original elsewhere leaves this reversal unmatched.
    let rows = |entry: &str, d: &str, c: &str, n: &str| {
        format!(
            "select r.id as rid, t.{d}_account_id as d, t.{d}_party_type as dt, t.{d}_party_id as di,
               t.{c}_account_id as c, t.{c}_party_type as ct, t.{c}_party_id as ci,
               t.currency, t.amount, t.base_amount, t.kind, {n} as n
             from accounting_entries r join accounting_transfers t on t.entry_id = r.{entry} and t.ledger_id = r.ledger_id
             where r.ledger_id = $1 and r.reverses_entry_id is not null"
        )
    };
    let sql = format!(
        "select rid as id from ({} union all {}) m
         group by rid, d, dt, di, c, ct, ci, currency, amount, base_amount, kind having sum(n) <> 0 limit {LIMIT}",
        rows("reverses_entry_id", "credit", "debit", "1"),
        rows("id", "debit", "credit", "-1")
    );
    ids(conn, sql, &[Val::Id(ledger_id)]).await
}

/// A journal counter: its series without the journal's prefix, its fiscal year and how many numbers it gave out.
pub(crate) struct Counter {
    pub(crate) series: String,
    pub(crate) scope: String,
    pub(crate) issued: i64,
}

/// The counters that number the journal, whatever the settings say now: a counter says so by its name. The others
/// number the application's documents, and the bare prefix is the lock of a year.
pub(crate) async fn journal_counters(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<Counter>> {
    let sql = "select series, scope, next_value from accounting_sequences where ledger_id = $1 and series <> '-'";
    let mut counters = Vec::new();
    for row in conn.fetch_all(sql, &[Val::Id(ledger_id)]).await? {
        if let Some(series) = row.text("series")?.strip_prefix('-') {
            counters.push(Counter {
                series: series.to_owned(),
                scope: row.text("scope")?,
                issued: row.int("next_value")?.saturating_sub(1),
            });
        }
    }
    Ok(counters)
}

/// What the entry numbers that start with a prefix look like.
pub(crate) struct Numbered {
    pub(crate) count: i64,
    /// Numbers are zero-padded, so the shortest, then smallest, is the lowest, and the longest, then greatest, the highest.
    pub(crate) lowest: Option<String>,
    pub(crate) highest: Option<String>,
    /// Not digits only, zero-padded to 6 and never longer with a leading zero.
    pub(crate) non_canonical: i64,
    /// Of another fiscal year than the counter's.
    pub(crate) foreign: i64,
}

/// `prefix` ends with '-'. The numbers that start with it are a range of the unique (ledger, number) index: numbers
/// compare byte for byte, so they are those from it up to the same text ending in '.', the next byte.
pub(crate) async fn numbered(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    prefix: &str,
    fiscal_year: &str,
) -> Result<Numbered> {
    let end = format!("{}.", prefix.strip_suffix('-').unwrap_or(prefix));
    let args = [Val::Id(ledger_id), Val::Text(prefix), Val::Text(&end)];
    let from = "from accounting_entries where ledger_id = $1 and number >= $2 and number < $3";

    let count = conn.fetch_one(format!("select count(*) as n {from}"), &args).await?.int("n")?;
    let mut ends = [None, None];
    for (end, direction) in ends.iter_mut().zip(["", " desc"]) {
        let sql = format!("select number {from} order by length(number){direction}, number{direction} limit 1");
        *end = conn.fetch_optional(sql, &args).await?.map(|row| row.text("number")).transpose()?;
    }
    let [lowest, highest] = ends;

    let digits_from = prefix.chars().count() + 1;
    let length = digits_from + 5;
    let not_digits = if conn.is_postgres() { "~ '[^0-9]'" } else { "glob '*[^0-9]*'" };
    // Otherwise '000003' and '0000003', or a suffix that sorts among the digits ('00000:'), could hide a gap.
    let sql = format!(
        "select count(*) as n {from} and (length(number) < {length}
           or (length(number) > {length} and substr(number, {digits_from}, 1) = '0')
           or substr(number, {digits_from}) {not_digits})"
    );
    let non_canonical = conn.fetch_one(sql, &args).await?.int("n")?;

    // Swapped between two years, numbers keep every count and range.
    let sql = format!(
        "select count(*) as n {from} and exists (select 1 from accounting_periods p
           where p.id = accounting_entries.period_id and p.fiscal_year <> $4)"
    );
    let [ledger, start, stop] = args;
    let foreign = conn.fetch_one(sql, &[ledger, start, stop, Val::Text(fiscal_year)]).await?.int("n")?;

    Ok(Numbered { count, lowest, highest, non_canonical, foreign })
}

/// How many entries of each fiscal year have no number.
pub(crate) async fn unnumbered_by_year(conn: &mut Conn<'_>, ledger_id: &str) -> Result<HashMap<String, i64>> {
    let sql = "select p.fiscal_year, count(*) as n from accounting_entries e
               join accounting_periods p on p.id = e.period_id
               where e.ledger_id = $1 and e.number is null group by p.fiscal_year";
    conn.fetch_all(sql, &[Val::Id(ledger_id)])
        .await?
        .iter()
        .map(|row| Ok((row.text("fiscal_year")?, row.int("n")?)))
        .collect()
}

pub(crate) async fn numbered_entries(conn: &mut Conn<'_>, ledger_id: &str) -> Result<i64> {
    let sql = "select count(*) as n from accounting_entries where ledger_id = $1 and number is not null";
    conn.fetch_one(sql, &[Val::Id(ledger_id)]).await?.int("n")
}

/// One balance, per account, currency and party, that a check reports.
pub(crate) struct BadBalance {
    pub(crate) code: String,
    pub(crate) currency: String,
    /// Only a raw write leaves one without the other.
    pub(crate) party_type: Option<String>,
    pub(crate) party_id: Option<String>,
    pub(crate) sum: i64,
}

fn bad_balance(row: &Row) -> Result<BadBalance> {
    Ok(BadBalance {
        code: row.text("code")?,
        currency: row.text("currency")?,
        party_type: row.opt_text("party_type")?,
        party_id: row.opt_text("party_id")?,
        sum: row.sum("total")?,
    })
}

/// The `never_negative` balances that are below zero at the end of `today` or of a later day with rows, at their lowest.
/// Filtered in the database, so a ledger with many parties is never loaded whole.
pub(crate) async fn negative_balances(conn: &mut Conn<'_>, ledger_id: &str, today: Date) -> Result<Vec<BadBalance>> {
    // Natural units (up = positive), with every row up to today in today's bucket.
    let sql = format!(
        "select code, currency, party_type, party_id, cast(min(balance) as text) as total from (
           select account_id, code, currency, party_type, party_id,
             sum(sum(units)) over (partition by account_id, currency, party_type, party_id order by d) as balance from (
               select s.account_id, a.code, s.currency, s.party_type, s.party_id,
                 case when s.entry_date < $2 then $2 else s.entry_date end as d,
                 s.amount * (case when a.type in ('asset', 'expense') then 1 else -1 end)
                   * (case when a.contra then -1 else 1 end) as units
               from accounting_transfer_sides s join accounting_accounts a on a.id = s.account_id
               where s.ledger_id = $1 and a.ledger_id = $1 and a.never_negative = true) r
           group by account_id, code, currency, party_type, party_id, d) b
         group by account_id, code, currency, party_type, party_id having min(balance) < 0
         order by code, currency, party_type, party_id limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id), Val::Date(today)], bad_balance).await
}

/// Foreign balances of assets and liabilities that are not revaluable, with no units but a base value.
pub(crate) async fn empty_holdings_with_value(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    base_currency: &str,
) -> Result<Vec<BadBalance>> {
    let sql = format!(
        "select a.code, s.currency, s.party_type, s.party_id, cast(sum(s.base_amount) as text) as total
         from accounting_transfer_sides s join accounting_accounts a on a.id = s.account_id
         where a.ledger_id = $1 and a.type in ('asset', 'liability') and a.revaluable = false and s.currency <> $2
         group by s.account_id, a.code, s.currency, s.party_type, s.party_id
         having sum(s.amount) = 0 and sum(s.base_amount) <> 0 order by a.code limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id), Val::Text(base_currency)], bad_balance).await
}

/// An account's totals in one currency, as text: past the limit they are no 64-bit integers.
pub(crate) struct LargeBalance {
    pub(crate) code: String,
    pub(crate) currency: String,
    pub(crate) amount: String,
    pub(crate) base: String,
}

/// Accounts past half of what a 64-bit integer holds, in units or base value.
pub(crate) async fn balances_near_the_limit(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<LargeBalance>> {
    let half = ints::HALF;
    let sql = format!(
        "select a.code, s.currency, cast(sum(s.amount) as text) as amount, cast(sum(s.base_amount) as text) as base
         from accounting_transfer_sides s join accounting_accounts a on a.id = s.account_id where s.ledger_id = $1
         group by s.account_id, a.code, s.currency
         having abs(sum(s.amount)) >= {half} or abs(sum(s.base_amount)) >= {half} order by a.code limit {LIMIT}"
    );
    list(conn, sql, &[Val::Id(ledger_id)], |row| {
        Ok(LargeBalance {
            code: row.text("code")?,
            currency: row.text("currency")?,
            amount: row.text("amount")?,
            base: row.text("base")?,
        })
    })
    .await
}
