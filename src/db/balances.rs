//! Balances are derived, never stored: closed-period totals (immutable, so never stale) plus the transfers dated after
//! the last hard close. Every read goes through the `accounting_transfer_sides` view: each transfer seen from its debit
//! side (+) and its credit side (-).

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::{Conn, Val};
use crate::domain::ints;
use crate::domain::reference::Reference;
use crate::error::Result;

/// Whose rows count.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Parties<'a> {
    /// Every party's, and the rows without one.
    All,
    /// Only the rows without a party.
    Without,
    /// One party's.
    One(&'a Reference),
}

/// What a sum is kept per.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Per {
    Account,
    Currency,
}

/// Which rows of a ledger are summed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub(crate) ledger_id: &'a str,
    /// The last day that counts; `None` for all time, future-dated rows included.
    pub(crate) as_of: Option<Date>,
    /// `None` for every account.
    pub(crate) account_id: Option<&'a str>,
    pub(crate) parties: Parties<'a>,
    /// `None` for every currency.
    pub(crate) currency: Option<&'a str>,
}

/// Signed, debit-positive totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Totals {
    /// Units of the currency. 0 in a sum over several currencies, where units add up to nothing.
    pub(crate) units: i64,
    /// Their value in the base currency.
    pub(crate) base: i64,
}

/// A statement with its conditions and their parameters, numbered as they are added.
pub(super) struct Query<'a> {
    pub(super) sql: String,
    pub(super) args: Vec<Val<'a>>,
}

impl<'a> Query<'a> {
    pub(super) fn new(sql: impl Into<String>) -> Self {
        Self { sql: sql.into(), args: Vec::new() }
    }

    /// Binds `value` and returns its number.
    pub(super) fn bind(&mut self, value: Val<'a>) -> usize {
        self.args.push(value);
        self.args.len()
    }

    /// `condition` ends where its parameter goes: `and("s.entry_date >=", day)`.
    pub(super) fn and(&mut self, condition: &str, value: Val<'a>) {
        let n = self.bind(value);
        self.sql += &format!(" and {condition} ${n}");
    }
}

/// Totals per account id or currency code. Closed-period totals are immutable and the open rows are read in one
/// statement, so units and base value come from the same moment even while postings commit.
pub(crate) async fn sums(conn: &mut Conn<'_>, scope: &Scope<'_>, per: Per) -> Result<BTreeMap<String, Totals>> {
    // One read of the closed periods decides both the totals and the contiguity test below: a period that closes between
    // the reads is left out of the totals and seen as unclosed, never neither.
    let mut query =
        Query::new("select id, ends_before from accounting_periods where ledger_id = $1 and status = 'closed'");
    query.bind(Val::Id(scope.ledger_id));
    // A period is fully covered when it ends before the day after the last day that counts. No period ends after
    // 9999-12-31, which has no day after it.
    if let Some(next) = scope.as_of.and_then(|day| day.tomorrow().ok()) {
        query.and("ends_before <=", Val::Date(next));
    }
    let mut closed_ids = Vec::new();
    let mut cutoff: Option<Date> = None;
    for row in conn.fetch_all(query.sql, &query.args).await? {
        closed_ids.push(row.text("id")?);
        cutoff = cutoff.max(Some(row.date("ends_before")?));
    }

    let Some(cutoff) = cutoff else {
        return rolled_forward(conn, scope, per, None).await;
    };
    let totals = rolled_forward(conn, scope, per, Some((cutoff, &closed_ids))).await?;

    // Roll forward only over a contiguous closed history: if a period before the cutoff is not among those totals
    // (possible after out-of-order closes) and holds an entry, scan everything. Checked after the read, so it sees every
    // entry that read could have missed (an entry committed into such a period in between). Periods tile time, so this
    // looks at the few unclosed periods, not at the history.
    let sql = format!(
        "select 1 as found from accounting_periods p where p.ledger_id = $1 and not ({}) and p.starts_on < $3
           and exists (select 1 from accounting_entries e where e.period_id = p.id) limit 1",
        conn.any("p.id", 2)
    );
    if conn.exists(sql, &[Val::Id(scope.ledger_id), Val::Ids(&closed_ids), Val::Date(cutoff)]).await? {
        return rolled_forward(conn, scope, per, None).await;
    }
    Ok(totals)
}

/// As [`sums`], from every row and no certificate.
pub(crate) async fn scan(conn: &mut Conn<'_>, scope: &Scope<'_>, per: Per) -> Result<BTreeMap<String, Totals>> {
    rolled_forward(conn, scope, per, None).await
}

/// The totals of the closed periods (which end by the cutoff) plus the rows dated from the cutoff on, or every row
/// without closed periods.
///
/// The totals name a party "type:id", so `a:b` with the id `c` would be answered with those of `a` with the id `b:c`. A
/// posting refuses a type with a colon: only rows written past it can have one, and those are read as they are.
async fn rolled_forward(
    conn: &mut Conn<'_>,
    scope: &Scope<'_>,
    per: Per,
    closed: Option<(Date, &[String])>,
) -> Result<BTreeMap<String, Totals>> {
    let key = match per {
        Per::Account => "account_id",
        Per::Currency => "currency",
    };
    let ambiguous = matches!(scope.parties, Parties::One(party) if party.kind.contains(':'));
    let closed = closed.filter(|_| !ambiguous);
    // Units of several currencies add up to nothing, and their sum could overflow where every real balance fits.
    let one_currency = scope.currency.is_some() || per == Per::Currency;
    let units = |column: &str| if one_currency { format!("sum({column})") } else { "0".to_owned() };
    let mut totals: BTreeMap<String, Totals> = BTreeMap::new();

    if let Some((_, ids)) = closed {
        let party_key = match scope.parties {
            Parties::All => None,
            Parties::Without => Some(String::new()),
            Parties::One(party) => Some(format!("{}:{}", party.kind, party.id)),
        };
        let mut query = Query::new(format!(
            "select b.{key} as k, cast({} as text) as units, cast(sum(b.base_debit) - sum(b.base_credit) as text) as base
             from accounting_period_balances b where {}",
            units("b.net_amount"),
            conn.any("b.period_id", 1)
        ));
        query.bind(Val::Ids(ids));
        if let Some(currency) = scope.currency {
            query.and("b.currency =", Val::Text(currency));
        }
        if let Some(party_key) = &party_key {
            query.and("b.party_key =", Val::Text(party_key));
        }
        if let Some(account_id) = scope.account_id {
            query.and("b.account_id =", Val::Id(account_id));
        }
        query.sql += &format!(" group by b.{key}");
        for row in conn.fetch_all(query.sql, &query.args).await? {
            totals.insert(row.text("k")?, Totals { units: row.sum("units")?, base: row.sum("base")? });
        }
    }

    let mut query = Query::new(format!(
        "select s.{key} as k, cast({} as text) as units, cast(sum(s.base_amount) as text) as base
         from accounting_transfer_sides s where s.ledger_id = $1",
        units("s.amount")
    ));
    query.bind(Val::Id(scope.ledger_id));
    if let Some((cutoff, _)) = closed {
        query.and("s.entry_date >=", Val::Date(cutoff));
    }
    if let Some(day) = scope.as_of {
        query.and("s.entry_date <=", Val::Date(day));
    }
    if let Some(account_id) = scope.account_id {
        query.and("s.account_id =", Val::Id(account_id));
    }
    if let Some(currency) = scope.currency {
        query.and("s.currency =", Val::Text(currency));
    }
    and_parties(&mut query, scope.parties);
    query.sql += &format!(" group by s.{key}");
    for row in conn.fetch_all(query.sql, &query.args).await? {
        let sum = totals.entry(row.text("k")?).or_default();
        sum.units = ints::add(sum.units, row.sum("units")?)?;
        sum.base = ints::add(sum.base, row.sum("base")?)?;
    }
    Ok(totals)
}

/// Limits rows of the sides view `s` to `parties`.
pub(super) fn and_parties<'a>(query: &mut Query<'a>, parties: Parties<'a>) {
    match parties {
        Parties::All => {}
        Parties::Without => query.sql += " and s.party_id is null",
        Parties::One(party) => {
            query.and("s.party_type =", Val::Text(&party.kind));
            query.and("s.party_id =", Val::Text(&party.id));
        }
    }
}

/// The signed units of exactly one (account, currency, party) balance at the end of `from` and of every later day with
/// rows, for the `never_negative` check. `Parties::Without` is a balance of its own there, not "every party".
pub(crate) async fn running_units(conn: &mut Conn<'_>, scope: &Scope<'_>, from: Date) -> Result<Vec<i64>> {
    let until = Scope { as_of: Some(from), ..*scope };
    let mut running = sums(conn, &until, Per::Account).await?.into_values().next().unwrap_or_default().units;
    let mut balances = vec![running];

    let mut query = Query::new(
        "select s.entry_date, cast(sum(s.amount) as text) as units from accounting_transfer_sides s where s.entry_date > $1",
    );
    query.bind(Val::Date(from));
    if let Some(account_id) = scope.account_id {
        query.and("s.account_id =", Val::Id(account_id));
    }
    if let Some(currency) = scope.currency {
        query.and("s.currency =", Val::Text(currency));
    }
    and_parties(&mut query, scope.parties);
    query.sql += " group by s.entry_date order by s.entry_date";
    for row in conn.fetch_all(query.sql, &query.args).await? {
        running = ints::add(running, row.sum("units")?)?;
        balances.push(running);
    }
    Ok(balances)
}
