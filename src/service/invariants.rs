//! The checks of the books. They only report: books are never "fixed" by a job, a human posts the correcting entry.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error as StdError;
use std::pin::Pin;

use serde_json::{Value, json};

use super::accounting::Accounting;
use super::periods::{checked_bounds, checked_year_bounds, last_day};
use crate::db::checks::{self, BadBalance, BadReversal, PeriodEndEntry};
use crate::db::{Conn, ledgers, periods};
use crate::domain::breach::{Breach, InvariantReport, Severity};
use crate::domain::calendar::PeriodCalendar;
use crate::domain::entry::{FISCAL_YEAR_SOURCE, REVALUATION_PURPOSE, YEAR_END_PURPOSE};
use crate::domain::ints;
use crate::domain::ledger::Ledger;
use crate::domain::period::PeriodStatus;
use crate::domain::period_end::is_run_of;
use crate::error::{Error, Result};

/// What [`Invariant::check`] returns: `Err` when the check could not run.
pub type CheckFuture<'a> = Pin<Box<dyn Future<Output = Result<(), Box<dyn StdError + Send + Sync>>> + Send + 'a>>;

/// A check of your own that [`Accounting::verify`] runs after the built-in ones, once per ledger, such as "every paid
/// invoice has a payment entry".
///
/// ```
/// use general_ledger::{Breach, CheckFuture, Conn, Invariant, Ledger};
///
/// struct InvoicesArePosted;
///
/// impl Invariant for InvoicesArePosted {
///     fn name(&self) -> &str {
///         "invoices_are_posted"
///     }
///
///     fn check<'a>(&'a self, conn: Conn<'a>, ledger: &'a Ledger, found: &'a mut Vec<Breach>) -> CheckFuture<'a> {
///         Box::pin(async move {
///             let Conn::Sqlite(conn) = conn else { return Err("SQLite only".into()) };
///             let sql = "select count(*) from invoices where posted_at is null";
///             let unposted: i64 = sqlx::query_scalar(sql).fetch_one(conn).await?;
///             if unposted > 0 {
///                 let message = format!("{unposted} invoices are not posted");
///                 found.push(Breach::new(self.name(), &ledger.id, message).with("invoices", unposted));
///             }
///             Ok(())
///         })
///     }
/// }
/// ```
pub trait Invariant: Send + Sync {
    /// A stable name for logs and alerts.
    fn name(&self) -> &str;

    /// Adds every breach in `ledger`'s books to `found`; what was added before a failure still counts.
    ///
    /// It runs in a transaction of its own, on PostgreSQL inside a read-only one: it can read, not write.
    fn check<'a>(&'a self, conn: Conn<'a>, ledger: &'a Ledger, found: &'a mut Vec<Breach>) -> CheckFuture<'a>;
}

/// Always run, whatever else is registered.
#[derive(Debug, Clone, Copy)]
enum BuiltIn {
    EntriesAreWellFormed,
    LedgerBalances,
    TransfersMatchTheirAccounts,
    EntriesWithinTheirPeriod,
    ReversalsMirrorOriginals,
    ClosedPeriodsUnchanged,
    NumbersAreGapless,
    NeverNegativeBalances,
    EmptyHoldingsCarryNoValue,
    BalancesFit,
}

impl BuiltIn {
    const ALL: [Self; 10] = [
        Self::EntriesAreWellFormed,
        Self::LedgerBalances,
        Self::TransfersMatchTheirAccounts,
        Self::EntriesWithinTheirPeriod,
        Self::ReversalsMirrorOriginals,
        Self::ClosedPeriodsUnchanged,
        Self::NumbersAreGapless,
        Self::NeverNegativeBalances,
        Self::EmptyHoldingsCarryNoValue,
        Self::BalancesFit,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::EntriesAreWellFormed => "entries_well_formed",
            Self::LedgerBalances => "ledger_balances",
            Self::TransfersMatchTheirAccounts => "transfers_match_their_accounts",
            Self::EntriesWithinTheirPeriod => "entries_within_their_period",
            Self::ReversalsMirrorOriginals => "reversals_mirror_originals",
            Self::ClosedPeriodsUnchanged => "closed_periods_unchanged",
            Self::NumbersAreGapless => "numbers_are_gapless",
            Self::NeverNegativeBalances => "never_negative_balances",
            Self::EmptyHoldingsCarryNoValue => "empty_holdings_carry_no_value",
            Self::BalancesFit => "balances_fit",
        }
    }
}

/// Where a built-in check puts what it finds.
struct Findings<'a> {
    invariant: &'static str,
    ledger_id: &'a str,
    breaches: &'a mut Vec<Breach>,
}

impl Findings<'_> {
    fn add(&mut self, severity: Severity, message: String, context: Value) {
        let mut breach = Breach::new(self.invariant, self.ledger_id, message).severity(severity);
        if let Value::Object(context) = context {
            breach.context = context;
        }
        self.breaches.push(breach);
    }

    /// Rows that break a rule.
    fn integrity(&mut self, message: String, context: Value) {
        self.add(Severity::Integrity, message, context);
    }

    /// The first [`Breach::LIST_LIMIT`] of `rows`, which hold one more when there are more, and then a marker.
    fn list<T>(&mut self, severity: Severity, rows: &[T], what: &str, describe: impl Fn(&T) -> (String, Value)) {
        for row in rows.iter().take(Breach::LIST_LIMIT) {
            let (message, context) = describe(row);
            self.add(severity, message, context);
        }
        if rows.len() > Breach::LIST_LIMIT {
            self.breaches.push(Breach::truncated(self.invariant, self.ledger_id, what).severity(severity));
        }
    }

    fn entries(&mut self, ids: &[String], message: &str, what: &str) {
        self.list(Severity::Integrity, ids, what, |id| (format!("entry {id} {message}"), json!({ "entry_id": id })));
    }
}

impl Accounting {
    /// Checks the books of every ledger, or of the ledgers with these ids. Run it on a schedule (daily is typical) and
    /// look at [`InvariantReport::exit_code`].
    ///
    /// A check that fails to run is reported (severity unchecked) and hides nothing of the others. A run that checked no
    /// ledger, or was given one that does not exist, is not ok.
    ///
    /// On PostgreSQL one ledger's checks read one snapshot, so a posting that commits meanwhile cannot make two reads
    /// disagree. Inside a transaction of yours, its isolation applies. On SQLite each check reads a snapshot of its own.
    pub async fn verify(&self, conn: impl Into<Conn<'_>>, ledger_ids: Option<&[&str]>) -> Result<InvariantReport> {
        let mut conn = conn.into();
        conn.assert_transaction_alive().await?;
        let mut breaches = Vec::new();
        let mut checked = 0_usize;
        match ledger_ids {
            Some(ids) => {
                for id in ids {
                    self.check_in_one_snapshot(&mut conn, id, &mut breaches).await?;
                    checked += 1;
                }
            }
            None => {
                for id in checks::lost_ledgers(&mut conn).await? {
                    let message = format!(
                        "accounts or periods of ledger {id} remain, but the ledger does not exist; they were not checked"
                    );
                    breaches.push(Breach::new("ledger_exists", id, message));
                }
                let mut page = checks::ledger_ids(&mut conn, "").await?;
                while let Some(last) = page.last().cloned() {
                    for id in &page {
                        self.check_in_one_snapshot(&mut conn, id, &mut breaches).await?;
                        checked += 1;
                    }
                    page = checks::ledger_ids(&mut conn, &last).await?;
                }
            }
        }
        if checked == 0 {
            // A wrong selection, or a connection to the wrong database, must not read as sound books.
            breaches.push(
                Breach::new("ledger_exists", "", "no ledger was given; nothing was checked")
                    .severity(Severity::Unchecked),
            );
        }
        Ok(InvariantReport { breaches })
    }

    async fn check_in_one_snapshot(&self, conn: &mut Conn<'_>, id: &str, breaches: &mut Vec<Breach>) -> Result<()> {
        if !conn.is_postgres() || conn.is_in_transaction() {
            return self.check_ledger(conn, id, breaches).await;
        }
        let mut tx = checks::begin_reading(conn).await?;
        checks::read_one_snapshot(&mut tx.conn()).await?;
        let result = self.check_ledger(&mut tx.conn(), id, breaches).await;
        tx.end(result).await
    }

    async fn check_ledger(&self, conn: &mut Conn<'_>, id: &str, breaches: &mut Vec<Breach>) -> Result<()> {
        let found = match ledgers::find(conn, id).await {
            // One damaged row must not keep the other ledgers from being checked.
            Err(Error::Database(e @ (sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)))) => {
                breaches.push(
                    Breach::new("ledger_exists", id, format!("the ledger cannot be read; nothing was checked: {e}"))
                        .severity(Severity::Unchecked),
                );
                return Ok(());
            }
            found => found?,
        };
        let Some(ledger) = found else {
            breaches.push(
                Breach::new("ledger_exists", id, "the ledger does not exist; nothing was checked")
                    .severity(Severity::Unchecked),
            );
            return Ok(());
        };
        for check in BuiltIn::ALL {
            if let Err(e) = self.run_built_in(conn, check, &ledger, breaches).await {
                breaches.push(failed(check.name(), &ledger, &e));
            }
        }
        for check in &self.invariants {
            if let Err(e) = run_custom(conn, check.as_ref(), &ledger, breaches).await {
                breaches.push(failed(check.name(), &ledger, e.as_ref()));
            }
        }
        Ok(())
    }

    /// Runs a check in a (sub)transaction of its own: a failed statement cannot abort the snapshot the other checks still
    /// read. What it found before it failed still counts.
    async fn run_built_in(
        &self,
        conn: &mut Conn<'_>,
        check: BuiltIn,
        ledger: &Ledger,
        breaches: &mut Vec<Breach>,
    ) -> Result<()> {
        let mut tx = checks::begin_reading(conn).await?;
        let conn = &mut tx.conn();
        let mut found = Findings { invariant: check.name(), ledger_id: &ledger.id, breaches };
        let result = match check {
            BuiltIn::EntriesAreWellFormed => self.entries_are_well_formed(conn, ledger, &mut found).await,
            BuiltIn::LedgerBalances => ledger_balances(conn, ledger, &mut found).await,
            BuiltIn::TransfersMatchTheirAccounts => transfers_match_their_accounts(conn, ledger, &mut found).await,
            BuiltIn::EntriesWithinTheirPeriod => self.entries_within_their_period(conn, ledger, &mut found).await,
            BuiltIn::ReversalsMirrorOriginals => reversals_mirror_originals(conn, ledger, &mut found).await,
            BuiltIn::ClosedPeriodsUnchanged => self.closed_periods_unchanged(conn, ledger, &mut found).await,
            BuiltIn::NumbersAreGapless => numbers_are_gapless(conn, ledger, &mut found).await,
            BuiltIn::NeverNegativeBalances => self.never_negative_balances(conn, ledger, &mut found).await,
            BuiltIn::EmptyHoldingsCarryNoValue => empty_holdings_carry_no_value(conn, ledger, &mut found).await,
            BuiltIn::BalancesFit => balances_fit(conn, ledger, &mut found).await,
        };
        tx.end(result).await
    }

    /// Period rows have a known status and agree with the ledger's calendar, and every entry's date is inside its period
    /// and not before the books start.
    ///
    /// A write into a closed period is caught exactly by [`closed_periods_unchanged`]. A write into an open period before a
    /// later closed one, possible with `sequential_close` off, is not caught: comparing `created_at` with `closed_at` would
    /// trust the clocks of two servers.
    async fn entries_within_their_period(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        found: &mut Findings<'_>,
    ) -> Result<()> {
        let calendar = self.calendar(ledger)?;
        let stored = checks::periods(conn, &ledger.id).await?;
        for p in &stored {
            let (start, end) = match checked_bounds(calendar.as_ref(), &p.key) {
                Ok(bounds) => bounds,
                Err(Error::InvalidArgument(_)) => {
                    found.integrity(
                        format!("period {} is not a key of the calendar", p.key),
                        json!({ "period": p.key }),
                    );
                    continue;
                }
                Err(e) => return Err(e),
            };
            if (Some(start), Some(end)) != (p.starts_on, p.ends_before) {
                let shown = |day: Option<jiff::civil::Date>| day.map_or("unreadable".to_owned(), |day| day.to_string());
                found.integrity(
                    format!("period {} bounds disagree with the calendar", p.key),
                    json!({
                        "period": p.key,
                        "stored": [shown(p.starts_on), shown(p.ends_before)],
                        "calendar": [start.to_string(), end.to_string()],
                    }),
                );
            }
            // Year-end closing and the hard close of a year's last period group by it.
            let year = calendar.fiscal_year(&p.key)?;
            if year != p.fiscal_year {
                found.integrity(
                    format!("period {} is stored in fiscal year {}; the calendar says {year}", p.key, p.fiscal_year),
                    json!({ "period": p.key, "stored": p.fiscal_year, "calendar": year }),
                );
            }
        }
        for p in stored.iter().filter(|p| PeriodStatus::from_stored(&p.status).is_none()) {
            found.integrity(
                format!("period {} has the unknown status '{}'", p.key, p.status),
                json!({ "period": p.key, "status": p.status }),
            );
        }

        // An entry whose period row is gone is in no period: no close and no balance read by period would count it.
        let outside = checks::entries_outside_their_period(conn, &ledger.id).await?;
        found.list(Severity::Integrity, &outside, "entries dated outside their period", |(id, is_lost)| {
            let what = if *is_lost { "belongs to no period" } else { "is dated outside its period" };
            (format!("entry {id} {what}"), json!({ "entry_id": id }))
        });

        // PostgreSQL's entry guard refuses these; on SQLite a raw write or a raw change of starts_on can leave one.
        let start = ledger.starts_on;
        let early = checks::entries_before(conn, &ledger.id, start).await?;
        found.entries(
            &early,
            &format!("is dated before the books start ({start})"),
            "entries dated before the books start",
        );
        Ok(())
    }

    /// A closed period still holds what its close certified: the same entry count and the same totals per account, currency
    /// and party; and the stored period totals (used to roll balances forward) still match.
    ///
    /// An edit that keeps those (a description, source, actor, memo or date inside the period rewritten, a transfer moved
    /// between entries) is not seen here. A hard close is final: a period that is not closed but still carries its close
    /// record or certificate rows was un-closed by a bypass, is reported, and is still compared with the certificate it kept.
    /// Only a bypass (a disabled trigger, raw SQL on SQLite) can break this.
    ///
    /// A period hard-closed before it ended is reported too: with sequential closes it refuses every posting up to its end, and
    /// nothing takes it back. Without `Config::allow_early_close` the crate never closes one, but the guards of PostgreSQL
    /// accept a raw close; with it, one that has not begun is reported for attention. A day of grace absorbs clocks that
    /// differ.
    async fn closed_periods_unchanged(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        found: &mut Findings<'_>,
    ) -> Result<()> {
        // Without a date (a damaged timezone, which the check of `never_negative` balances reports) the rest still counts.
        let tomorrow = self.today(ledger).ok().and_then(|today| today.tomorrow().ok());
        let early_allowed = self.config().allow_early_close;
        for period in checks::periods_with_a_close(conn, &ledger.id).await? {
            let key = &period.key;
            if let (Some(starts_on), Some(ends_before), Some(tomorrow)) =
                (period.starts_on, period.ends_before, tomorrow)
                && period.status == PeriodStatus::Closed.as_str()
                && (if early_allowed { starts_on } else { ends_before }) > tomorrow
            {
                let (severity, what) = if early_allowed {
                    (Severity::Attention, format!("it began ({starts_on})"))
                } else {
                    let what = format!("it ended ({ends_before}), which allow_early_close is off for");
                    (Severity::Integrity, what)
                };
                found.add(
                    severity,
                    format!("period {key} was hard-closed before {what}; postings up to its end are refused"),
                    json!({
                        "period": key,
                        "starts_on": starts_on.to_string(),
                        "ends_before": ends_before.to_string(),
                    }),
                );
            }
            if period.status != PeriodStatus::Closed.as_str() {
                let status = &period.status;
                found.integrity(
                    format!(
                        "period {key} is {status} but carries a hard-close record or certificate; a hard close is final"
                    ),
                    json!({ "period": key }),
                );
                if period.checksum.is_none() {
                    continue;
                }
            }
            let (entry_count, checksum) = periods::live_certificate(conn, &period.id).await?;
            if Some(&checksum) != period.checksum.as_ref() || Some(entry_count) != period.entry_count {
                found.integrity(
                    format!("closed period {key} changed since its close"),
                    json!({ "period": key, "certified_entries": period.entry_count, "live_entries": entry_count }),
                );
            }
            if periods::stored_certificate(conn, &period.id, entry_count).await? != checksum {
                found.integrity(
                    format!("stored totals of period {key} disagree with its lines"),
                    json!({ "period": key }),
                );
            }
        }
        Ok(())
    }

    /// Every entry has all its transfers (at least one), numbered 1 to their count, and every transfer is well-formed:
    /// amounts >= 0, not both zero, the ledger's base currency, base = amount in the base currency, a party type exactly when
    /// a party id, not the same account and party on both sides, a known kind. On PostgreSQL these are CHECK constraints and
    /// foreign keys; on SQLite this is the only check.
    ///
    /// Year-end closes and revaluations carry the key and the date the crate gives them: an ordinary entry relabelled as a
    /// year-end close would leave the income statement. A raw write that copies all of it is not seen.
    async fn entries_are_well_formed(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        found: &mut Findings<'_>,
    ) -> Result<()> {
        let incomplete = checks::incomplete_entries(conn, &ledger.id).await?;
        found.list(Severity::Integrity, &incomplete, "incomplete entries", |e| {
            let what = if e.transfers == e.declared && e.transfers > 0 {
                format!("has a transfer numbered outside 1..{}", e.declared)
            } else {
                format!("has {} of its {} transfers", e.transfers, e.declared)
            };
            let context = json!({ "entry_id": e.id, "declared": e.declared, "transfers": e.transfers });
            (format!("entry {} {what}", e.id), context)
        });

        let malformed = checks::malformed_transfers(conn, &ledger.id, &ledger.base_currency).await?;
        found.list(Severity::Integrity, &malformed, "malformed transfers", |id| {
            (format!("transfer {id} is malformed"), json!({ "transfer_id": id }))
        });

        let calendar = self.calendar(ledger)?;
        let mut posing = Vec::new();
        let mut page = checks::period_end_entries(conn, &ledger.id, "").await?;
        while let Some(last) = page.last().map(|entry| entry.id.clone()) {
            for entry in page {
                if !is_keyed_and_dated(&entry, ledger, calendar.as_ref())? {
                    posing.push(entry);
                }
            }
            if posing.len() > Breach::LIST_LIMIT {
                break;
            }
            page = checks::period_end_entries(conn, &ledger.id, &last).await?;
        }
        found.list(Severity::Integrity, &posing, "system entries keyed otherwise", |e| {
            let what = if e.source_type == FISCAL_YEAR_SOURCE { "a year-end close" } else { "a revaluation" };
            let context = json!({
                "entry_id": e.id,
                "source_id": e.source_id,
                "purpose": e.purpose,
                "entry_date": e.entry_date.map(|day| day.to_string()),
            });
            (format!("entry {} is marked {what} but is not keyed and dated as one", e.id), context)
        });
        Ok(())
    }

    /// Every `never_negative` balance (per currency and party) that is below zero today, in the ledger's timezone, or on
    /// any later date with rows (a future-dated deposit does not hide a shortfall).
    ///
    /// Ordinary postings cannot cause one; a reversal can (a deposit reversed after the user spent it), and this is where
    /// it shows up: who owes what, to be settled by a human. A balance that was negative only in the past is not listed.
    async fn never_negative_balances(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        found: &mut Findings<'_>,
    ) -> Result<()> {
        let negative = checks::negative_balances(conn, &ledger.id, self.today(ledger)?).await?;
        found.list(Severity::Attention, &negative, "negative never_negative balances", |b| {
            let message = format!("account {}{} is at {} {}", b.code, whose(b), b.sum, b.currency);
            (message, context_of(b, "balance"))
        });
        Ok(())
    }
}

async fn run_custom(
    conn: &mut Conn<'_>,
    check: &dyn Invariant,
    ledger: &Ledger,
    breaches: &mut Vec<Breach>,
) -> Result<(), Box<dyn StdError + Send + Sync>> {
    let mut tx = checks::begin_reading(conn).await?;
    // On an error the transaction is dropped, which rolls it back.
    check.check(tx.conn(), ledger, breaches).await?;
    Ok(tx.end(Ok(())).await?)
}

fn failed(invariant: &str, ledger: &Ledger, error: &(dyn StdError + 'static)) -> Breach {
    Breach::new(invariant, &ledger.id, format!("check failed: {error}")).severity(Severity::Unchecked)
}

/// Whether a year-end close or a revaluation has the key, the purpose and the date the crate gives one.
fn is_keyed_and_dated(entry: &PeriodEndEntry, ledger: &Ledger, calendar: &dyn PeriodCalendar) -> Result<bool> {
    let Some(name) = entry.source_id.strip_prefix(&ledger.id).and_then(|rest| rest.strip_prefix(':')) else {
        return Ok(false);
    };
    if entry.source_type != FISCAL_YEAR_SOURCE {
        let is_its_day = entry.entry_date.is_some_and(|day| day.to_string() == name);
        return Ok(is_its_day && is_run_of(&entry.purpose, REVALUATION_PURPOSE));
    }
    if !entry.is_adjustment || !is_run_of(&entry.purpose, YEAR_END_PURPOSE) {
        return Ok(false);
    }
    match checked_year_bounds(calendar, name) {
        Ok((_, end)) => Ok(entry.entry_date == Some(last_day(end)?)),
        Err(Error::InvalidArgument(_)) => Ok(false), // the calendar has no such year
        Err(e) => Err(e),
    }
}

/// The sides view every report reads sums to zero in base amounts and in every currency, so every report sees balanced
/// books. Stored rows balance by construction ([`entries_are_well_formed`] checks them): this catches a view that no
/// longer shows each transfer from both sides. (It reads only the view: a report query that drops a side on its own is
/// not caught here.)
async fn ledger_balances(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let mut base = 0;
    for sum in checks::currency_sums(conn, &ledger.id).await? {
        base = ints::add(base, sum.base)?;
        if sum.amount != 0 {
            found
                .integrity(format!("ledger does not balance in {}", sum.currency), json!({ "currency": sum.currency }));
        }
    }
    if base != 0 {
        found.integrity("ledger does not balance in the base currency".into(), json!({ "sum": base }));
    }
    Ok(())
}

/// Every side of every transfer has its entry and its account and agrees with that account: same ledger, postable, the
/// account's fixed currency, and its party rule. A cross-ledger side is a tenant leak. The exchange account only carries
/// generated rows: a `normal` row on it was written directly. Accounts themselves keep the row rules SQLite has no CHECK
/// for: a known type and party rule, and only assets and liabilities revaluable.
async fn transfers_match_their_accounts(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let accounts = checks::invalid_accounts(conn, &ledger.id).await?;
    found.list(Severity::Integrity, &accounts, "accounts breaking their row rules", |(id, code)| {
        let message = format!("account {code} has an invalid type, parties rule or revaluable flag");
        (message, json!({ "account_id": id }))
    });

    let sides = checks::sides_breaking_account_rules(conn, &ledger.id, ledger.exchange_account.as_deref()).await?;
    found.list(Severity::Integrity, &sides, "transfer sides breaking their account's rules", |s| {
        let message = format!("{} side of transfer {} breaks its account's rules", s.side, s.transfer_id);
        (message, json!({ "transfer_id": s.transfer_id, "side": s.side, "account_id": s.account_id }))
    });
    Ok(())
}

/// A reversal is the exact mirror of its original, transfer by transfer (each with its sides swapped: same accounts,
/// parties, currency, amounts and kind), is dated on or after it, and is never itself reversed. Year-end closes and hold
/// entries are never reversed either. An entry is flagged a reversal exactly when it names what it reverses (the CHECK
/// that SQLite lacks).
async fn reversals_mirror_originals(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let flags = checks::entries_with_wrong_reversal_flags(conn, &ledger.id).await?;
    found.entries(
        &flags,
        "has reversal flags that disagree with reverses_entry_id",
        "entries with inconsistent reversal flags",
    );
    for (what, message, plural) in [
        (BadReversal::OfAReversal, "reverses a reversal", "reversals of reversals"),
        (
            BadReversal::OfAFinalEntry,
            "reverses a year-end close or a hold entry, which are never reversed",
            "reversals of year-end closes or hold entries",
        ),
        (
            BadReversal::OfAnotherLedger,
            "reverses an entry outside this ledger",
            "reversals of entries outside this ledger",
        ),
        (
            BadReversal::BeforeItsOriginal,
            "is dated before the entry it reverses",
            "reversals dated before their original",
        ),
    ] {
        let ids = checks::bad_reversals(conn, &ledger.id, what).await?;
        found.entries(&ids, message, plural);
    }

    let unmatched = checks::unmirrored_reversals(conn, &ledger.id).await?;
    let mut seen = HashSet::new();
    for id in unmatched.iter().take(Breach::LIST_LIMIT).filter(|id| seen.insert(*id)) {
        found.integrity(format!("reversal {id} is not the mirror of its original"), json!({ "entry_id": id }));
    }
    if unmatched.len() > Breach::LIST_LIMIT {
        found.breaches.push(Breach::truncated(found.invariant, found.ledger_id, "unmatched reversal rows"));
    }
    Ok(())
}

/// Each entry-number counter has issued exactly as many numbers as there are numbered entries in its scope, the lowest is
/// 1 and the highest is the last issued. With the unique (ledger, number) index that means 1..n with no gap and no
/// duplicate, and each is of the counter's fiscal year. Numbered entries of a scope with no counter (a deleted counter), a
/// fiscal year numbered in more than one series, and entries without a number in a fiscal year that has a counter, are
/// reported too.
async fn numbers_are_gapless(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let mut counted = 0;
    let mut unnumbered_by_year: Option<HashMap<String, i64>> = None;
    let mut series_of_scope: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut scopes = HashSet::new();
    for counter in checks::journal_counters(conn, &ledger.id).await? {
        let (series, scope, issued) = (&counter.series, &counter.scope, counter.issued);
        let prefix = format!("{series}-{scope}-");
        let numbered = checks::numbered(conn, &ledger.id, &prefix, scope).await?;
        let count = numbered.count;
        counted += count;
        let suffix = |number: &Option<String>| {
            number.as_deref().map(|number| leading_int(number.strip_prefix(&prefix).unwrap_or_default()))
        };
        let (lowest, highest) = (suffix(&numbered.lowest), suffix(&numbered.highest));

        if numbered.non_canonical > 0 {
            let odd = numbered.non_canonical;
            found.integrity(
                format!("{prefix}* has {odd} entries numbered in a non-canonical form"),
                json!({ "scope": scope, "non_canonical": odd }),
            );
        }
        if count != issued || (count > 0 && (lowest != Some(1) || highest != Some(issued))) {
            let show = |end: Option<i64>| end.map(|n| n.to_string()).unwrap_or_default();
            found.integrity(
                format!(
                    "{prefix}* has {count} entries numbered {}..{} for {issued} issued numbers",
                    show(lowest),
                    show(highest)
                ),
                json!({ "scope": scope, "issued": issued, "entries": count, "lowest": lowest, "highest": highest }),
            );
        }
        if numbered.foreign > 0 {
            let foreign = numbered.foreign;
            found.integrity(
                format!("{foreign} entries numbered {prefix}* are of another fiscal year"),
                json!({ "scope": scope, "foreign": foreign }),
            );
        }
        if count > 0 {
            series_of_scope.entry(scope.clone()).or_default().push(series.clone());
        }
        if !scopes.insert(scope.clone()) {
            continue;
        }
        // Numbering turned off for a while, or a raw insert: an entry outside the year's continuous sequence. Every year
        // in one read.
        let by_year = match &mut unnumbered_by_year {
            Some(by_year) => by_year,
            unread => unread.insert(checks::unnumbered_by_year(conn, &ledger.id).await?),
        };
        let unnumbered = by_year.get(scope).copied().unwrap_or(0);
        if unnumbered > 0 {
            found.integrity(
                format!("{unnumbered} entries of fiscal year {scope} have no {series} number"),
                json!({ "scope": scope, "unnumbered": unnumbered }),
            );
        }
    }

    // The series changed mid-year: each may be gapless, the year's numbering is not one continuous sequence.
    for (scope, mut series) in series_of_scope {
        if series.len() > 1 {
            series.sort();
            found.integrity(
                format!("fiscal year {scope} is numbered in {} series ({})", series.len(), series.join(", ")),
                json!({ "scope": scope, "series": series }),
            );
        }
    }

    let uncounted = checks::numbered_entries(conn, &ledger.id).await? - counted;
    if uncounted != 0 {
        found.integrity(
            format!("{uncounted} entries are numbered in a scope with no counter"),
            json!({ "entries": uncounted }),
        );
    }
    Ok(())
}

/// The number its leading digits make; 0 without any. A number in another form is reported as non-canonical.
fn leading_int(text: &str) -> i64 {
    let digits = text.bytes().take_while(u8::is_ascii_digit);
    digits.fold(0, |n: i64, digit| n.saturating_mul(10).saturating_add(i64::from(digit - b'0')))
}

/// A foreign-currency balance of an asset or liability account that is not revaluable carries no base value once it holds
/// no units. A residue means a disposal or settlement relieved something other than the carrying value, so the gain or
/// loss stayed on the balance sheet instead of reaching the exchange account (relieve at the carrying value and declare
/// the difference as an exchange gain or loss). Revaluable accounts are left out: the next revaluation clears such a
/// residue into the exchange account.
async fn empty_holdings_carry_no_value(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let empty = checks::empty_holdings_with_value(conn, &ledger.id, &ledger.base_currency).await?;
    found.list(Severity::Attention, &empty, "empty holdings that carry a value", |b| {
        let message = format!(
            "account {}{} holds no {} but carries {} in the base currency",
            b.code,
            whose(b),
            b.currency,
            b.sum
        );
        (message, context_of(b, "base_amount"))
    });
    Ok(())
}

/// No account is past half of what a 64-bit integer holds, in units or in base value. Posting does not sum an account on
/// every increase, so nothing else says so before the balance stops fitting, and from then on reading it, withdrawing from
/// it and hard-closing its period all fail. Warned of at half, there is time to act.
async fn balances_fit(conn: &mut Conn<'_>, ledger: &Ledger, found: &mut Findings<'_>) -> Result<()> {
    let large = checks::balances_near_the_limit(conn, &ledger.id).await?;
    found.list(Severity::Attention, &large, "balances close to the 64-bit limit", |b| {
        let message = format!(
            "account {} holds {} {} (base {}), more than half of what a 64-bit integer holds",
            b.code, b.amount, b.currency, b.base
        );
        let context = json!({ "account": b.code, "currency": b.currency, "amount": b.amount, "base_amount": b.base });
        (message, context)
    });
    Ok(())
}

fn whose(balance: &BadBalance) -> String {
    let kind = balance.party_type.as_deref().unwrap_or_default();
    balance.party_id.as_ref().map(|id| format!(" for {kind}:{id}")).unwrap_or_default()
}

fn context_of(balance: &BadBalance, sum: &str) -> Value {
    json!({
        "account": balance.code,
        "currency": balance.currency,
        "party_type": balance.party_type,
        "party_id": balance.party_id,
        sum: balance.sum,
    })
}
