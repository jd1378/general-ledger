//! Adjustments built from balances: the revaluation of balances in other currencies and the year-end close. Both post as
//! adjustments, so they reach a soft-closed period, and both can run again: a run posts only what is still left to adjust,
//! as a supplementary entry, and nothing when nothing is left.

use std::collections::BTreeMap;

use jiff::civil::Date;
use serde_json::json;

use super::accounting::Accounting;
use super::accounts::find_account;
use super::periods::{assert_storable_year, checked_year_bounds, last_day};
use crate::db::accounts::{self, Lock};
use crate::db::{Conn, entries, ledgers, period_end, periods};
use crate::domain::account::Account;
use crate::domain::dates;
use crate::domain::entry::{Entry, FISCAL_YEAR_SOURCE, REVALUATION_PURPOSE, REVALUATION_SOURCE, YEAR_END_PURPOSE};
use crate::domain::ledger::Ledger;
use crate::domain::period_end::{
    RETAINED_EARNINGS, assert_takes_year_end, closing_lines, revaluation_lines, run_number, run_purpose,
};
use crate::domain::reference::Reference;
use crate::domain::system_entry::{Body, SystemEntry};
use crate::error::{Error, Result};

fn refuse<T>(message: String) -> Result<T> {
    Err(Error::InvalidEntry(message))
}

impl Accounting {
    /// Re-measures the balances in other currencies on revaluable accounts: brings the base amount of each, per account,
    /// currency and party, to what `to_base_amount` says it is worth on `date`. The difference goes to the ledger's exchange
    /// account. Run it at each period end, on or after the date: the closing rate of a later date is not known yet.
    ///
    /// ```no_run
    /// # async fn example(
    /// #     accounting: general_ledger::Accounting,
    /// #     ledger: general_ledger::Ledger,
    /// #     conn: &mut sqlx::PgConnection,
    /// # ) -> general_ledger::Result<()> {
    /// use general_ledger::Error;
    /// use jiff::civil::date;
    ///
    /// // USD cents per 100 EUR cents, on 30 November. In 128 bits: a balance times a rate may not fit 64.
    /// let eur = 108_i128;
    /// accounting
    ///     .revalue(conn, &ledger, date(2026, 11, 30), |_account, currency, amount| match currency {
    ///         "EUR" => i64::try_from(i128::from(amount) * eur / 100).map_err(|e| Error::Overflow(e.to_string())),
    ///         _ => Err(Error::InvalidArgument(format!("No rate for {currency}."))),
    ///     }, None)
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// `to_base_amount` gets the account, the currency and the balance's units, signed debit-positive: negative for a
    /// liability. Its result has the same sign (a linear conversion does; a magnitude would rewrite a liability as an asset)
    /// and is 0 for no units; anything else is refused, and an error it returns stops the run. A result of 2^62 or more in
    /// size is refused too: [`verify`](Self::verify) would warn of the balance. No other limit applies, not even
    /// `Config::max_line_amount`: a wrong rate is booked as it is. A balance with neither units nor base value is not asked
    /// for. It runs under the ledger's exclusive lock, so postings to the ledger wait for it:
    /// have the rates ready, do not fetch them in it.
    ///
    /// A run is refused before one that still stands, or before a later reversal of an earlier run. Returns the entry, or
    /// when nothing is left to adjust the latest run of this date that still stands (`None` without one):
    /// [`Entry::was_recently_created`] tells which.
    pub async fn revalue(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        date: Date,
        to_base_amount: impl FnMut(&Account, &str, i64) -> Result<i64>,
        actor: Option<&Reference>,
    ) -> Result<Option<Entry>> {
        let mut conn = conn.into();
        let day = dates::storable(date)?;
        if day > self.today(ledger)? {
            return refuse(format!(
                "A revaluation is dated on or before today, at a closing rate already known ({day} is later)."
            ));
        }
        let mut tx = conn.begin().await?;
        let result = self.revalue_in(&mut tx.conn(), &ledger.id, day, to_base_amount, actor).await;
        tx.end(result).await
    }

    async fn revalue_in(
        &self,
        conn: &mut Conn<'_>,
        ledger_id: &str,
        day: Date,
        to_base_amount: impl FnMut(&Account, &str, i64) -> Result<i64>,
        actor: Option<&Reference>,
    ) -> Result<Option<Entry>> {
        let ledger = &lock(conn, ledger_id).await?;
        if let Some(later) = self.revaluation_standing_after(conn, ledger, day, None, day).await? {
            // An earlier revaluation would shift the book values a later one already brought to target, on every date it
            // stands.
            return refuse(format!("A revaluation dated {} exists; revalue on or after it.", later.entry_date));
        }
        // A later reversal of a revaluation dated on or before `day` would undo a difference this run measures against, once
        // more, on its own date.
        if let Some(reversed_on) = entries::revaluation_reversed_after(conn, &ledger.id, day).await? {
            return refuse(format!(
                "A reversal of an earlier revaluation is dated {reversed_on}; revalue on or after it."
            ));
        }
        let positions = period_end::positions(conn, ledger, day).await?;
        let exchange = ledger.exchange_account.as_deref().unwrap_or_default();
        let lines = revaluation_lines(positions, exchange, to_base_amount)?;
        if !lines.is_empty() {
            // Only now: a ledger with nothing to revalue needs no exchange account.
            self.exchange_account(conn, ledger).await?;
        }
        let run = SystemEntry {
            source: Reference::new(REVALUATION_SOURCE, format!("{}:{day}", ledger.id)),
            purpose: REVALUATION_PURPOSE.into(),
            date: day,
            description: format!("Currency revaluation {day}"),
            body: Body::Lines(lines),
            adjusting: true,
            actor: actor.cloned(),
            reverses_entry_id: None,
            meta: None,
        };
        self.post_run(conn, ledger, run).await
    }

    /// Posts the closing entry of a fiscal year: moves every revenue and expense balance, per currency and party, into the
    /// account `retained_earnings`, dated on the last day of the year. It closes no period (see
    /// [`hard_close_period`](Self::hard_close_period)), and income statements leave it out.
    ///
    /// ```no_run
    /// # async fn example(
    /// #     accounting: general_ledger::Accounting,
    /// #     ledger: general_ledger::Ledger,
    /// #     conn: &mut sqlx::PgConnection,
    /// # ) -> general_ledger::Result<()> {
    /// accounting.post_year_end_close(&mut *conn, &ledger, "2026", "3900", None).await?;
    /// // Then the year's last period closes for good.
    /// accounting.hard_close_period(&mut *conn, &ledger, "2026-12", None).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Years close in order: a year is refused while an earlier one still has revenue or expenses, since closing it would
    /// sweep that year too. `retained_earnings` is a postable equity account that takes every currency, needs no party and
    /// may go negative; every run of a year closes into the same one.
    ///
    /// It is never reversed. After a late adjustment run it again: it then posts what is left. Returns the entry, or when
    /// nothing is left the latest run (`None` without one): [`Entry::was_recently_created`] tells which.
    pub async fn post_year_end_close(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        fiscal_year: &str,
        retained_earnings: &str,
        actor: Option<&Reference>,
    ) -> Result<Option<Entry>> {
        let mut conn = conn.into();
        let mut tx = conn.begin().await?;
        let result = self.close_year_in(&mut tx.conn(), &ledger.id, fiscal_year, retained_earnings, actor).await;
        tx.end(result).await
    }

    async fn close_year_in(
        &self,
        conn: &mut Conn<'_>,
        ledger_id: &str,
        fiscal_year: &str,
        retained_earnings: &str,
        actor: Option<&Reference>,
    ) -> Result<Option<Entry>> {
        let ledger = &lock(conn, ledger_id).await?;
        let calendar = self.calendar(ledger)?;
        assert_storable_year(calendar.as_ref(), fiscal_year)?;
        // Share-locked like a posting's accounts: a rule changed meanwhile is waited for and seen here, or waits for this
        // close.
        let retained = find_account(conn, ledger, retained_earnings).await?;
        let retained = accounts::rules(conn, &retained.id, Lock::Shared).await?;
        let retained = retained.ok_or(Error::Database(sqlx::Error::RowNotFound))?;
        assert_takes_year_end(&retained)?;
        let source = Reference::new(FISCAL_YEAR_SOURCE, format!("{}:{fiscal_year}", ledger.id));
        // Every run of a year closes into one account: a supplement into another would split the year's earnings without a
        // word. Read from the runs' own record: one whose revenue equals its expenses has no row on that account.
        let earlier = entries::of_source(conn, &ledger.id, &source).await?.into_iter().find_map(|run| run.meta);
        if let Some(earlier) = earlier.as_ref().and_then(|meta| meta.get(RETAINED_EARNINGS)?.as_str())
            && earlier != retained.code
        {
            return refuse(format!(
                "Fiscal year {fiscal_year} was closed into {earlier}; close it into the same account again."
            ));
        }

        let (start, end) = checked_year_bounds(calendar.as_ref(), fiscal_year)?;
        if !self.config().allow_early_close && self.today(ledger)? < end {
            return refuse(format!("Fiscal year {fiscal_year} has not ended yet."));
        }

        // At the end of every earlier year, revenue and expense accounts must be empty, or that year was not closed. (A year
        // with nothing to close, e.g. an idle one, needs no closing entry.)
        let mut earlier_years = BTreeMap::new();
        for year in periods::fiscal_years_before(conn, &ledger.id, start).await? {
            earlier_years.insert(checked_year_bounds(calendar.as_ref(), &year)?.1.min(start), year);
        }
        let year_ends = earlier_years.keys().copied().collect();
        if let Some(unclosed) = self.first_unclosed_year_end(conn, ledger, year_ends).await?
            && let Some(year) = earlier_years.get(&unclosed)
        {
            return refuse(format!("Close fiscal year {year} before {fiscal_year}."));
        }
        let last_day = last_day(end)?;
        self.assert_not_too_far_ahead(ledger, last_day)?; // reachable with allow_early_close

        // Every balance was zero at the year's start (checked above), so the year's own rows are what is left to sweep.
        let results = period_end::year_results(conn, &ledger.id, start, end).await?;
        let run = SystemEntry {
            source,
            purpose: YEAR_END_PURPOSE.into(),
            date: last_day,
            description: format!("Close fiscal year {fiscal_year}"),
            body: Body::Lines(closing_lines(results, &ledger.base_currency, &retained.code)?),
            adjusting: true,
            actor: actor.cloned(),
            reverses_entry_id: None,
            meta: Some(json!({ RETAINED_EARNINGS: retained.code })),
        };
        self.post_run(conn, ledger, run).await
    }

    /// Posts `run` as the next run of its source, or returns the latest that still stands when it has no lines: an unchanged
    /// run (or a retry) posts nothing.
    async fn post_run(&self, conn: &mut Conn<'_>, ledger: &Ledger, run: SystemEntry) -> Result<Option<Entry>> {
        let mut earlier = entries::of_source(conn, &ledger.id, &run.source).await?;
        if matches!(&run.body, Body::Lines(lines) if lines.is_empty()) {
            earlier.sort_by_key(run_number);
            while let Some(latest) = earlier.pop() {
                if entries::reversal_of(conn, &latest.id).await?.is_none() {
                    return Ok(Some(latest));
                }
            }
            return Ok(None);
        }
        let purpose = run_purpose(&run.purpose, earlier.len() + 1);
        self.post_system(conn, ledger, &SystemEntry { purpose, ..run }).await.map(Some)
    }
}

/// The ledger, locked against every posting: none can land between the balances read here and the entry built from them.
async fn lock(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Ledger> {
    let ledger = ledgers::lock_exclusive(conn, ledger_id).await?;
    conn.assert_read_committed("Revaluation and the year-end close").await?;
    // As a close does: entry ids are ordered against this entry.
    ledgers::touch(conn, &ledger.id).await?;
    Ok(ledger)
}
