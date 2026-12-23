//! The reads behind the income statement and account statements.

use std::collections::{BTreeMap, HashMap};

use jiff::civil::Date;

use super::balances::{Parties, Query, and_parties};
use super::{Conn, Val, unreadable};
use crate::domain::account::AccountType;
use crate::domain::entry::FISCAL_YEAR_SOURCE;
use crate::domain::report::TrialBalanceRow;
use crate::error::Result;

/// The accounts of the ledger with a net other than zero as rows of a report, by code. Only what a report shows is read,
/// so an account with a rule nobody knows, or an unused one of an unknown type, which the invariants report, does not take
/// the reports away.
pub(crate) async fn rows(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    net: impl Fn(&str) -> Option<i64>,
) -> Result<Vec<TrialBalanceRow>> {
    let sql =
        "select id, code, name, type, contra, parent_id from accounting_accounts where ledger_id = $1 order by code";
    let mut rows = Vec::new();
    for row in conn.fetch_all(sql, &[Val::Id(ledger_id)]).await? {
        let account_id = row.text("id")?;
        let Some(net) = net(&account_id).filter(|net| *net != 0) else {
            continue;
        };
        let account_type = row.text("type")?;
        rows.push(TrialBalanceRow {
            account_id,
            code: row.text("code")?,
            name: row.text("name")?,
            account_type: AccountType::from_stored(&account_type)
                .ok_or_else(|| unreadable("account type", &account_type))?,
            net,
            contra: row.bool("contra")?,
            parent_id: row.opt_text("parent_id")?,
        });
    }
    Ok(rows)
}

/// Signed base-currency sums per revenue and expense account over `[from, to]`, without the year-end closing entries.
pub(crate) async fn income(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    from: Date,
    to: Date,
) -> Result<BTreeMap<String, i64>> {
    // The accounts are named up front: the rows are then read along the per-account indexes, with no join per row. The
    // closing entries are found in the same statement as the rows: read before it, one that commits in between would
    // sweep the report to zero.
    let accounts: Vec<String> = conn
        .fetch_all(
            "select id from accounting_accounts where ledger_id = $1 and type in ('revenue', 'expense')",
            &[Val::Id(ledger_id)],
        )
        .await?
        .iter()
        .map(|row| row.text("id"))
        .collect::<Result<_>>()?;
    let sql = format!(
        "select s.account_id, cast(sum(s.base_amount) as text) as net from accounting_transfer_sides s
         where s.ledger_id = $1 and {} and s.entry_date >= $3 and s.entry_date <= $4
           and s.entry_id not in (select id from accounting_entries
             where ledger_id = $1 and source_type = $5 and entry_date >= $3 and entry_date <= $4)
         group by s.account_id",
        conn.any("s.account_id", 2)
    );
    let args = [Val::Id(ledger_id), Val::Ids(&accounts), Val::Date(from), Val::Date(to), Val::Text(FISCAL_YEAR_SOURCE)];
    conn.fetch_all(sql, &args).await?.iter().map(|row| Ok((row.text("account_id")?, row.sum("net")?))).collect()
}

/// Which movements a statement lists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Movements<'a> {
    pub(crate) account_id: &'a str,
    pub(crate) from: Date,
    pub(crate) to: Date,
    pub(crate) parties: Parties<'a>,
    /// Its units; `None` for base amounts across currencies.
    pub(crate) currency: Option<&'a str>,
    /// One row per line as written, instead of one per entry.
    pub(crate) detailed: bool,
}

/// One entry's net on the account, or one line as written.
#[derive(Debug, Clone)]
pub(crate) struct Movement {
    pub(crate) date: Date,
    pub(crate) entry_id: String,
    pub(crate) number: Option<String>,
    pub(crate) description: String,
    pub(crate) memo: Option<String>,
    /// Signed, debit-positive.
    pub(crate) net: i64,
    /// Where a detailed line sits in its entry: its first `seq`, and whether it is on the debit side.
    pub(crate) line: Option<(i64, bool)>,
}

/// Rows per page of a statement.
pub(crate) const PAGE: usize = 500;

/// The page of movements after `after` (the last one seen), oldest first.
///
/// A fresh query per page, continuing after the last row seen: offsets would skip or repeat rows when entries are posted
/// mid-stream. Rows of entries before the last one seen are skipped before grouping, along the per-account index, so a
/// page costs the same however deep it is; the exact cut is on the lines.
pub(crate) async fn page(
    conn: &mut Conn<'_>,
    movements: &Movements<'_>,
    after: Option<&Movement>,
) -> Result<Vec<Movement>> {
    let column = if movements.currency.is_some() { "s.amount" } else { "s.base_amount" };
    // A written line may be stored over several transfers: its sides summed back per side, currency, party and memo are
    // the line.
    let (columns, group, order) = if movements.detailed {
        (
            "s.entry_date, s.entry_id, s.side, s.memo, min(s.seq) as seq",
            "s.entry_date, s.entry_id, s.side, s.currency, s.party_type, s.party_id, s.memo",
            "s.entry_date, s.entry_id, seq, s.side",
        )
    } else {
        ("s.entry_date, s.entry_id", "s.entry_date, s.entry_id", "s.entry_date, s.entry_id")
    };
    let mut query = Query::new(format!(
        "select {columns}, cast(sum({column}) as text) as net from accounting_transfer_sides s where s.account_id = $1"
    ));
    query.bind(Val::Id(movements.account_id));
    query.and("s.entry_date >=", Val::Date(movements.from));
    query.and("s.entry_date <=", Val::Date(movements.to));
    if let Some(currency) = movements.currency {
        query.and("s.currency =", Val::Text(currency));
    }
    and_parties(&mut query, movements.parties);
    let mut having = String::new();
    if let Some(last) = after {
        let (date, id) = (query.bind(Val::Date(last.date)), query.bind(Val::Id(&last.entry_id)));
        let past = if last.line.is_some() { ">=" } else { ">" };
        query.sql += &format!(" and (s.entry_date, s.entry_id) {past} (${date}, ${id})");
        if let Some((seq, debit)) = last.line {
            let (seq, side) =
                (query.bind(Val::Int(seq)), query.bind(Val::Text(if debit { "debit" } else { "credit" })));
            having = format!(
                " having (s.entry_date <> ${date} or s.entry_id <> ${id} or min(s.seq) > ${seq}
                    or (min(s.seq) = ${seq} and s.side > ${side}))"
            );
        }
    }
    // Grouped and cut to a page first; the entries' texts are read for that page only.
    let sql = format!(
        "select s.*, e.number, e.description from ({} group by {group}{having} order by {order} limit {PAGE}) s
         join accounting_entries e on e.id = s.entry_id order by {}",
        query.sql,
        order.replace(" seq", " s.seq")
    );
    let rows = conn.fetch_all_planned(sql, &query.args).await?;
    rows.iter()
        .map(|row| {
            Ok(Movement {
                date: row.date("entry_date")?,
                entry_id: row.text("entry_id")?,
                number: row.opt_text("number")?,
                description: row.text("description")?,
                memo: if movements.detailed { row.opt_text("memo")? } else { None },
                net: row.sum("net")?,
                line: if movements.detailed { Some((row.int("seq")?, row.text("side")? == "debit")) } else { None },
            })
        })
        .collect()
}

/// The codes of an entry's accounts on each side, other than the statement's own.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) debit: Vec<String>,
    pub(crate) credit: Vec<String>,
}

/// Per entry, the other accounts on each side, by code, from the whole entry (never from how lines were paired).
pub(crate) async fn counter_accounts(
    conn: &mut Conn<'_>,
    account_id: &str,
    entry_ids: &[String],
) -> Result<HashMap<String, Counters>> {
    let sql = format!(
        "select distinct s.entry_id, s.side, a.code from accounting_transfer_sides s
         join accounting_accounts a on a.id = s.account_id where {} and s.account_id <> $2 order by a.code",
        conn.any("s.entry_id", 1)
    );
    let mut counters: HashMap<String, Counters> = HashMap::new();
    for row in conn.fetch_all(sql, &[Val::Ids(entry_ids), Val::Id(account_id)]).await? {
        let entry = counters.entry(row.text("entry_id")?).or_default();
        if row.text("side")? == "debit" { &mut entry.debit } else { &mut entry.credit }.push(row.text("code")?);
    }
    Ok(counters)
}
