//! Accounting periods.
//!
//! Locking protocol: every posting holds the ledger row `for share` until it commits; closing a period takes it `for
//! update`. So a close waits for postings in flight and a posting waits for a close in flight, and the "is this period
//! open?" read can never be stale at commit time.

use jiff::ToSpan as _;
use jiff::civil::Date;

use super::accounting::Accounting;
use super::ids::IDS;
use crate::db::{Conn, ledgers, periods};
use crate::domain::calendar::PeriodCalendar;
use crate::domain::dates;
use crate::domain::ledger::Ledger;
use crate::domain::period::{Period, PeriodStatus};
use crate::domain::reference::Reference;
use crate::error::{Error, Result};

/// How far ahead periods are prepared.
const PREPARE_YEARS: i16 = 10;

fn not_closable<T>(message: String) -> Result<T> {
    Err(Error::PeriodNotClosable(message))
}

fn assert_actor(actor: Option<&Reference>) -> Result<()> {
    actor.map_or(Ok(()), |actor| actor.assert_storable("An actor"))
}

/// Dates are stored and compared as `Y-m-d` text: a fiscal year that starts before 0001 or ends after 9999 has none.
pub(crate) fn assert_storable_year(calendar: &dyn PeriodCalendar, fiscal_year: &str) -> Result<()> {
    let (start, _) = calendar.fiscal_year_bounds(fiscal_year)?;
    if start.year() < 1 {
        return Err(Error::InvalidArgument(format!("Fiscal year {fiscal_year} is not within the years 0001 to 9999.")));
    }
    checked_year_bounds(calendar, fiscal_year)?;
    Ok(())
}

/// The day before an exclusive end.
pub(super) fn last_day(end: Date) -> Result<Date> {
    end.yesterday().map_err(|_| Error::InvalidArgument(format!("Expected a Y-m-d date (got {end}).")))
}

/// The bounds of a period, checked against its key. A calendar of the application that gives the last day as the end, say,
/// would count that day's entries twice, and a walk from period to period would never end. Bounds whose first or last day the
/// calendar cannot name are past its range, which is no mistake: they are left unchecked.
pub(super) fn checked_bounds(calendar: &dyn PeriodCalendar, key: &str) -> Result<(Date, Date)> {
    checked("period", key, calendar.bounds(key)?, |day| calendar.key(day))
}

/// The same for a fiscal year: its close would leave out what was posted on a last day given as the end.
pub(super) fn checked_year_bounds(calendar: &dyn PeriodCalendar, fiscal_year: &str) -> Result<(Date, Date)> {
    let year_of = |day| calendar.fiscal_year(&calendar.key(day)?);
    checked("fiscal year", fiscal_year, calendar.fiscal_year_bounds(fiscal_year)?, year_of)
}

fn checked(
    what: &str,
    name: &str,
    (start, end): (Date, Date),
    name_of: impl Fn(Date) -> Result<String>,
) -> Result<(Date, Date)> {
    // `None`: a day the calendar cannot name.
    let holds = |day: Date| match name_of(day) {
        Ok(other) => Ok(Some(other == name)),
        Err(Error::InvalidArgument(_)) => Ok(None),
        Err(e) => Err(e),
    };
    if start < end {
        let (Some(first), Some(last)) = (holds(start)?, holds(last_day(end)?)?) else { return Ok((start, end)) };
        let before = start.yesterday().ok().map(holds).transpose()?.flatten();
        if first && last && before != Some(true) && holds(end)? != Some(true) {
            return Ok((start, end));
        }
    }
    Err(Error::Configuration(format!(
        "The calendar gives {start} to {end} as the bounds of {what} {name}. They must be its first day and the day after its \
         last one, and exactly the days between must belong to it."
    )))
}

impl Accounting {
    /// Creates period rows ahead of time, from a scheduled job and outside posting transactions. Postings then only read
    /// period rows, and two transactions that each post into several new periods cannot deadlock on each other's.
    ///
    /// Periods before the books start or behind a close are skipped: nothing can post there, and an open row there would
    /// block later closes. At most ten years ahead.
    pub async fn prepare_periods(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        from: Date,
        to: Date,
    ) -> Result<()> {
        let mut conn = conn.into();
        let (from, to) = (dates::storable(from)?, dates::storable(to)?);
        if from > to {
            return Err(Error::InvalidArgument(format!("Period range starts after it ends ({from} > {to}).")));
        }
        let today = self.today(ledger)?;
        let year = today.year() + PREPARE_YEARS;
        // A 29 February with no such day ten years on is 1 March there.
        let horizon =
            Date::new(year, today.month(), today.day()).or_else(|_| Date::new(year, 3, 1)).unwrap_or(Date::MAX);
        if to > horizon {
            // A typo in the year would write thousands of rows, which freeze the ledger's calendar.
            return Err(Error::InvalidArgument(format!(
                "Periods are prepared at most {PREPARE_YEARS} years ahead (until {horizon}, got {to})."
            )));
        }
        let mut tx = conn.begin().await?;
        let result = self.prepare_in(&mut tx.conn(), &ledger.id, from, to).await;
        tx.end(result).await
    }

    async fn prepare_in(&self, conn: &mut Conn<'_>, ledger_id: &str, from: Date, to: Date) -> Result<()> {
        // The ledger first, as every other path that creates a period.
        let ledger = ledgers::lock_shared(conn, ledger_id).await?;
        let calendar = self.calendar(&ledger)?;
        let locked = periods::watermarks(conn, &ledger.id).await?.locked;
        let first = from.max(ledger.starts_on).max(locked.unwrap_or(from));
        if first > to {
            return Ok(());
        }
        let last = calendar.key(to)?;
        let mut key = calendar.key(first)?;
        loop {
            self.ensure_period(conn, &ledger, &key).await?;
            if key == last {
                return Ok(());
            }
            key = calendar.key(checked_bounds(calendar.as_ref(), &key)?.1)?;
        }
    }

    /// The period of `date` for a ledger the caller has share-locked. Refuses a date before the books start or behind a hard
    /// close; behind a soft close, only an adjustment passes.
    pub(crate) async fn period_for_posting(
        &self,
        conn: &mut Conn<'_>,
        locked: &Ledger,
        date: Date,
        adjustment: bool,
    ) -> Result<Period> {
        // Accounting dates are calendar dates, never instants: the timezones of the ledger, the application and the database
        // may all differ.
        if date < locked.starts_on {
            return Err(Error::PeriodClosed(format!("{date} is before the books start ({}).", locked.starts_on)));
        }
        let marks = periods::watermarks(conn, &locked.id).await?;
        if marks.closed.is_some_and(|end| end > date) {
            return Err(Error::PeriodClosed(format!(
                "{date} is inside a closed period; post the correction in an open period."
            )));
        }
        if !adjustment && marks.locked.is_some_and(|end| end > date) {
            return Err(Error::PeriodClosed(format!(
                "{date} is inside a soft-closed period; only adjustments may post there."
            )));
        }
        let key = self.calendar(locked)?.key(date)?;
        self.ensure_period(conn, locked, &key).await
    }

    /// Whether an entry (an adjustment, if `adjustment`) may be dated `day`.
    pub(crate) async fn accepts(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        day: Date,
        adjustment: bool,
    ) -> Result<bool> {
        let marks = periods::watermarks(conn, &ledger.id).await?;
        let end = if adjustment { marks.closed } else { marks.locked };
        Ok(ledger.starts_on <= day && end.is_none_or(|end| end <= day))
    }

    /// Finds or creates the period row for `key`. The caller holds the ledger lock.
    pub(crate) async fn ensure_period(&self, conn: &mut Conn<'_>, ledger: &Ledger, key: &str) -> Result<Period> {
        if let Some(existing) = periods::find(conn, &ledger.id, key).await? {
            return Ok(existing);
        }
        // The overlap guard reads the periods other writers committed; a REPEATABLE READ snapshot could miss one (and a
        // racing insert's row).
        conn.assert_read_committed("Creating a period").await?;
        let calendar = self.calendar(ledger)?;
        let fiscal_year = calendar.fiscal_year(key)?;
        assert_storable_year(calendar.as_ref(), &fiscal_year)?;
        let (starts_on, ends_before) = checked_bounds(calendar.as_ref(), key)?;
        let new = periods::NewPeriod {
            id: &IDS.next()?,
            ledger_id: &ledger.id,
            key,
            fiscal_year: &fiscal_year,
            starts_on,
            ends_before,
            created_at: self.now(),
        };
        periods::insert_if_missing(conn, &new).await?;
        periods::find(conn, &ledger.id, key).await?.ok_or(Error::Database(sqlx::Error::RowNotFound))
    }

    /// The ledger's period with this key, or `None` when it has no row yet: nothing was posted to it.
    pub async fn period(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger, key: &str) -> Result<Option<Period>> {
        checked_bounds(self.calendar(ledger)?.as_ref(), key)?; // refuses a malformed key before it reaches the database
        periods::find(&mut conn.into(), &ledger.id, key).await
    }

    /// Every period of the ledger that has a row, by date.
    pub async fn periods(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger) -> Result<Vec<Period>> {
        periods::all(&mut conn.into(), &ledger.id).await
    }

    /// Soft close: ordinary postings are refused, adjustments (accruals, revaluation, audit adjustments, the year-end
    /// close) still post. Undone by [`reopen_period`](Self::reopen_period). Idempotent on a soft-closed period; a
    /// hard-closed one is refused.
    pub async fn soft_close_period(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        let mut conn = conn.into();
        assert_actor(actor)?;
        let mut tx = conn.begin().await?;
        let result = self.soft_close_in(&mut tx.conn(), ledger, key, actor).await;
        tx.end(result).await
    }

    async fn soft_close_in(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        conn.assert_read_committed("A soft close").await?;
        checked_bounds(self.calendar(ledger)?.as_ref(), key)?; // refuses a malformed key before it reaches the database
        if let Some(done) = already_in(conn, ledger, key, PeriodStatus::SoftClosed).await? {
            self.assert_after_start(ledger, key)?;
            return Ok(done);
        }
        let ledger = &ledgers::lock_exclusive(conn, &ledger.id).await?;
        self.assert_after_start(ledger, key)?;
        let period = self.ensure_period(conn, ledger, key).await?;
        match period.status {
            PeriodStatus::Closed => {
                return not_closable(format!("Period {key} is hard-closed; it cannot be soft-closed."));
            }
            PeriodStatus::SoftClosed => return Ok(period),
            PeriodStatus::Open => {}
        }
        self.assert_ended(ledger, &period)?;
        self.assert_no_earlier(conn, ledger, &period, &[PeriodStatus::Open], "Soft-close").await?;
        periods::soft_close(conn, &period.id, self.now(), actor).await?;
        periods::refresh(conn, &period.id).await
    }

    /// Reopens a soft-closed period and every later soft-closed one, so a soft close never sits after an open period
    /// (refused once it, or a later one, is hard-closed). On an open or missing period it reopens the later soft closes; a
    /// missing one with none after it is refused. Returns the period named.
    ///
    /// The rows keep only the latest reopen, so record the reason, and which periods a cascade reopened, in your
    /// application.
    pub async fn reopen_period(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        let mut conn = conn.into();
        assert_actor(actor)?;
        let mut tx = conn.begin().await?;
        let result = self.reopen_in(&mut tx.conn(), ledger, key, actor).await;
        tx.end(result).await
    }

    async fn reopen_in(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        conn.assert_read_committed("A reopen").await?;
        self.assert_after_start(ledger, key)?;
        let start = checked_bounds(self.calendar(ledger)?.as_ref(), key)?.0;
        // Nothing to reopen: no exclusive lock either (see `already_in`).
        if let Some(open) = already_in(conn, ledger, key, PeriodStatus::Open).await?
            && periods::soft_closed_from(conn, &ledger.id, start).await?.is_empty()
        {
            return Ok(open);
        }
        let ledger = &ledgers::lock_exclusive(conn, &ledger.id).await?;
        self.assert_after_start(ledger, key)?;
        let existing = periods::find(conn, &ledger.id, key).await?;
        let soft_closed = periods::soft_closed_from(conn, &ledger.id, start).await?;
        let status = existing.as_ref().map(|period| period.status);
        // Checked before a row is created: an open row behind a hard close would block every later close.
        let behind_a_close = status == Some(PeriodStatus::Closed)
            || self.closed_through(conn, ledger).await?.is_some_and(|end| end > start);
        let period = match existing {
            Some(open) if status == Some(PeriodStatus::Open) && soft_closed.is_empty() => return Ok(open),
            _ if behind_a_close => {
                return not_closable(format!("Period {key} is behind a hard close and cannot reopen."));
            }
            Some(period) => period,
            None if soft_closed.is_empty() => {
                // Its row would freeze the ledger's calendar for nothing.
                return not_closable(format!("Period {key} was never closed; there is nothing to reopen."));
            }
            None => self.ensure_period(conn, ledger, key).await?,
        };
        if !soft_closed.is_empty() {
            periods::reopen(conn, &soft_closed, self.now(), actor).await?;
        }
        periods::refresh(conn, &period.id).await
    }

    /// Closes a period for good: certifies what it holds (totals per account, currency and party, entry count, checksum)
    /// and refuses every later write dated inside it. Idempotent: closing a closed period returns it unchanged.
    ///
    /// The period must have ended, and with [`Config::sequential_close`](crate::Config::sequential_close) every earlier one
    /// must be closed. The last period of a fiscal year is refused while the year has revenue or expenses that
    /// [`post_year_end_close`](Self::post_year_end_close) has not moved.
    pub async fn hard_close_period(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        let mut conn = conn.into();
        assert_actor(actor)?;
        let mut tx = conn.begin().await?;
        let result = self.hard_close_in(&mut tx.conn(), ledger, key, actor).await;
        tx.end(result).await
    }

    async fn hard_close_in(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        key: &str,
        actor: Option<&Reference>,
    ) -> Result<Period> {
        conn.assert_read_committed("A hard close").await?;
        checked_bounds(self.calendar(ledger)?.as_ref(), key)?; // as in a soft close
        if let Some(done) = already_in(conn, ledger, key, PeriodStatus::Closed).await? {
            return Ok(done);
        }
        let ledger = &ledgers::lock_exclusive(conn, &ledger.id).await?;
        self.assert_after_start(ledger, key)?;
        let period = self.ensure_period(conn, ledger, key).await?;
        if period.is_closed() {
            return Ok(period);
        }
        self.assert_ended(ledger, &period)?;
        self.assert_no_earlier(conn, ledger, &period, &[PeriodStatus::Open, PeriodStatus::SoftClosed], "Close").await?;
        self.assert_year_closed(conn, ledger, &period).await?;

        // Hashed as stored rather than summed a second time (on PostgreSQL the period guard then checks the stored rows
        // against the transfers).
        periods::write_certificate_rows(conn, &period.id).await?;
        let entry_count = periods::count_entries(conn, &period.id).await?;
        let checksum = periods::stored_certificate(conn, &period.id, entry_count).await?;
        periods::hard_close(conn, &period.id, self.now(), actor, entry_count, &checksum).await?;
        periods::refresh(conn, &period.id).await
    }

    /// The exclusive end of the latest hard-closed period.
    pub(crate) async fn closed_through(&self, conn: &mut Conn<'_>, ledger: &Ledger) -> Result<Option<Date>> {
        Ok(periods::watermarks(conn, &ledger.id).await?.closed)
    }

    /// The year-end close is dated on the year's last day: once a hard close covers that day it could never post, and every
    /// later year would be refused. So no period that ends on or after a fiscal year's end closes before that year's revenue
    /// and expenses are swept (a year with nothing to sweep needs no close), whatever order periods close in.
    async fn assert_year_closed(&self, conn: &mut Conn<'_>, ledger: &Ledger, period: &Period) -> Result<()> {
        let calendar = self.calendar(ledger)?;
        // The latest year end on or before the period's end: its own year's, or else the end of the year before it.
        let (year_start, year_end) = checked_year_bounds(calendar.as_ref(), &calendar.fiscal_year(&period.key)?)?;
        let latest = if period.ends_before == year_end { year_end } else { year_start };
        // Every year end this close would newly cover is checked, not only the latest: a running total that is zero at one
        // year end (a reversal in the next year) says nothing about the year end before it. Year ends already behind a hard
        // close were checked by that close, and nothing posts behind it since. A year without period rows holds no entries,
        // so its end has the same totals as the end before it.
        let closed_through = self.closed_through(conn, ledger).await?;
        let mut year_ends = vec![latest];
        for year in periods::fiscal_years_before(conn, &ledger.id, latest).await? {
            year_ends.push(checked_year_bounds(calendar.as_ref(), &year)?.1);
        }
        year_ends.retain(|end| closed_through.is_none_or(|closed| *end > closed) && *end <= latest);
        year_ends.sort_unstable();
        year_ends.dedup();

        if let Some(end) = self.first_unclosed_year_end(conn, ledger, year_ends).await? {
            let year = calendar.fiscal_year(&calendar.key(last_day(end)?)?)?;
            return not_closable(format!(
                "Post the year-end close of fiscal year {year} before hard-closing {}.",
                period.key
            ));
        }
        Ok(())
    }

    /// The first of `year_ends` (ascending exclusive dates) at which a revenue or expense balance, per account, currency and
    /// party, is not zero. Year ends behind the last hard close were checked by the close that covered them, and nothing
    /// posts behind it since, so every such balance is zero at the latest of them: the pass over the rows starts there, not
    /// at the books start.
    pub(crate) async fn first_unclosed_year_end(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        mut year_ends: Vec<Date>,
    ) -> Result<Option<Date>> {
        let from = self.year_end_closed_through(conn, ledger).await?;
        year_ends.retain(|end| from.is_none_or(|from| *end > from));
        let first = periods::first_unbalanced_year_end(conn, &ledger.id, from, &year_ends).await?;
        Ok(first.and_then(|i| year_ends.get(i).copied()))
    }

    /// The latest fiscal year end on or before the last hard close's end.
    async fn year_end_closed_through(&self, conn: &mut Conn<'_>, ledger: &Ledger) -> Result<Option<Date>> {
        let Some(closed_through) = self.closed_through(conn, ledger).await? else {
            return Ok(None);
        };
        let calendar = self.calendar(ledger)?;
        let year = calendar.fiscal_year(&calendar.key(last_day(closed_through)?)?)?;
        let (start, end) = checked_year_bounds(calendar.as_ref(), &year)?;
        Ok(Some(if end == closed_through { end } else { start }))
    }

    /// A period wholly before the books start holds nothing to close, and its row would block later closes.
    fn assert_after_start(&self, ledger: &Ledger, key: &str) -> Result<()> {
        if checked_bounds(self.calendar(ledger)?.as_ref(), key)?.1 <= ledger.starts_on {
            return not_closable(format!("Period {key} is before the books start ({}).", ledger.starts_on));
        }
        Ok(())
    }

    fn assert_ended(&self, ledger: &Ledger, period: &Period) -> Result<()> {
        if !self.config().allow_early_close && self.today(ledger)? < period.ends_before {
            return not_closable(format!("Period {} has not ended yet.", period.key));
        }
        Ok(())
    }

    /// With `sequential_close` on, every period from the books start up to this one must have a row that is not `blocking`. A
    /// month nobody posted in has no row: it blocks too, so it cannot be skipped by its absence (close it, which creates its
    /// row). Reads only: nothing is created here.
    async fn assert_no_earlier(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        period: &Period,
        blocking: &[PeriodStatus],
        verb: &str,
    ) -> Result<()> {
        if !self.config().sequential_close {
            return Ok(());
        }
        let statuses = periods::statuses(conn, &ledger.id, ledger.starts_on, period.starts_on).await?;
        let calendar = self.calendar(ledger)?;
        let mut key = calendar.key(ledger.starts_on)?;
        loop {
            let (start, end) = checked_bounds(calendar.as_ref(), &key)?;
            if start >= period.starts_on {
                return Ok(());
            }
            if statuses.get(&key).is_none_or(|status| blocking.contains(status)) {
                return not_closable(format!("{verb} {key} before {}.", period.key));
            }
            key = calendar.key(end)?;
        }
    }

    /// `max_future_days`, for every date a caller chooses.
    pub(crate) fn assert_not_too_far_ahead(&self, ledger: &Ledger, date: Date) -> Result<()> {
        let Some(max) = self.config().max_future_days else {
            return Ok(());
        };
        // A limit past the last date there is limits nothing.
        let limit =
            1.day().checked_mul(i64::from(max)).ok().map(|span| self.today(ledger).map(|day| day.checked_add(span)));
        match limit.transpose()? {
            Some(Ok(limit)) if date > limit => {
                Err(Error::InvalidEntry(format!("Entry date {date} is more than {max} days ahead.")))
            }
            _ => Ok(()),
        }
    }
}

/// The period, if it is already in `status`: an idempotent close returns it without the exclusive ledger lock, which would
/// stall every posting of the ledger for nothing. A hard close is final; a soft close ends only by a reopen, which the
/// caller cannot tell from one just after.
async fn already_in(conn: &mut Conn<'_>, ledger: &Ledger, key: &str, status: PeriodStatus) -> Result<Option<Period>> {
    Ok(periods::find(conn, &ledger.id, key).await?.filter(|period| period.status == status))
}
