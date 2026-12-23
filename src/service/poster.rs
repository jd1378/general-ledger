//! The single writer of the journal. Lines are checked here for a clear error (and by the database for writers that go
//! around the crate), then paired into balanced transfers and stored.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::civil::Date;

use super::accounting::Accounting;
use super::ids::IDS;
use super::sequences::{JOURNAL, assert_series, format_number};
use crate::db::accounts::{self, Lock};
use crate::db::balances::{self, Parties, Scope};
use crate::db::{Conn, currencies, entries, ledgers, sequences};
use crate::domain::account::{Account, PartyRule};
use crate::domain::draft::EntryDraft;
use crate::domain::entry::{
    Entry, EntryPreview, FISCAL_YEAR_SOURCE, REVALUATION_SOURCE, REVERSAL_SOURCE, Transfer, is_hold_purpose,
};
use crate::domain::ledger::Ledger;
use crate::domain::pairer::{PairedTransfer, ResolvedLine};
use crate::domain::reference::{AsReference, Reference};
use crate::domain::system_entry::{Body, SystemEntry};
use crate::domain::{dates, resolve, text};
use crate::error::{Error, InsufficientBalance, Result};

/// The longest description and line memo, in characters.
const MAX_TEXT: usize = 500;

/// What an entry is built from.
#[derive(Clone, Copy)]
enum Content<'a> {
    Draft(&'a EntryDraft),
    System(&'a SystemEntry),
}

/// Everything about an entry but its transfers.
#[derive(Clone, Copy)]
struct Posting<'a> {
    source: &'a Reference,
    purpose: &'a str,
    reverses: Option<&'a str>,
    date: Date,
    description: &'a str,
    adjusting: bool,
    actor: Option<&'a Reference>,
    meta: Option<&'a serde_json::Value>,
    content: Content<'a>,
}

/// One balance an entry decreases: of an account, in a currency, of a party.
struct Guarded<'a> {
    account: &'a Account,
    currency: &'a str,
    party: Option<&'a Reference>,
}

impl Posting<'_> {
    /// What makes a retry the same posting. A line without a currency is in the ledger's base currency.
    fn fingerprint(&self, base_currency: &str) -> String {
        match self.content {
            Content::Draft(draft) => draft.fingerprint(base_currency),
            Content::System(entry) => entry.fingerprint(),
        }
    }
}

impl Accounting {
    /// Posts a draft. Idempotent on (ledger, source, purpose): posting the same lines again returns the entry already
    /// written ([`Entry::was_recently_created`] tells which); different lines under the same key are
    /// [`Error::IdempotencyConflict`]. A key stays taken after its entry is reversed: post the correction under another
    /// purpose. A replay returns the stored entry even when it has been reversed since (see
    /// [`reversal_of`](Self::reversal_of) where that matters).
    ///
    /// So a key must be one document's alone: give the document its id before posting. With 0 or an empty id for every one
    /// not saved yet, the second with the same lines counts as a retry of the first and is not posted.
    /// [`Entry::was_recently_created`] says whether this call wrote the entry.
    ///
    /// An entry is atomic on its own. When it belongs to a source document, post it inside the transaction that saves that
    /// document, so the two commit or roll back together.
    pub async fn post(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger, draft: &EntryDraft) -> Result<Entry> {
        self.validate(ledger, draft)?;
        let posting = Posting {
            source: draft.source(),
            purpose: draft.purpose(),
            reverses: None,
            date: draft.date(),
            description: draft.description(),
            adjusting: draft.is_adjusting_entry(),
            actor: draft.actor(),
            meta: draft.meta_data(),
            content: Content::Draft(draft),
        };
        self.post_once(&mut conn.into(), ledger, posting).await
    }

    /// The lines and transfers [`post`](Self::post) would store, without writing. It checks the draft, its accounts and
    /// `max_line_amount`, not the period, `never_negative` balances or an entry already posted under the same key: posting
    /// can still be refused for those.
    pub async fn preview(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        draft: &EntryDraft,
    ) -> Result<EntryPreview> {
        self.validate(ledger, draft)?;
        let mut conn = conn.into();
        // As stored, like `post`: the one passed in may be older than a change of its currency or exchange account.
        let ledger = &ledgers::must_exist(&mut conn, &ledger.id).await?;
        let lines = self.resolve(&mut conn, ledger, draft).await?;
        let transfers = resolve::pair(&lines)?;
        Ok(EntryPreview { lines, transfers })
    }

    /// Posts an entry the crate builds itself (a reversal, a revaluation, a year-end close), without the draft and account
    /// checks of [`post`](Self::post).
    pub(crate) async fn post_system(&self, conn: &mut Conn<'_>, ledger: &Ledger, entry: &SystemEntry) -> Result<Entry> {
        assert_description(&entry.description)?;
        if let Some(actor) = &entry.actor {
            actor.assert_storable("An actor")?;
        }
        let posting = Posting {
            source: &entry.source,
            purpose: &entry.purpose,
            reverses: entry.reverses_entry_id.as_deref(),
            date: entry.date,
            description: &entry.description,
            adjusting: entry.adjusting,
            actor: entry.actor.as_ref(),
            meta: entry.meta.as_ref(),
            content: Content::System(entry),
        };
        self.post_once(conn, ledger, posting).await
    }

    /// Corrects an entry of the ledger by posting its exact mirror: every stored transfer with its sides swapped (read again
    /// by id within the ledger: the entry passed in only names it).
    ///
    /// Dated on the original's date while its period still takes it (open, or soft-closed for an adjusting original), else
    /// today in the ledger's timezone. An explicit `date` (within `max_future_days`, never before the original's) overrides.
    ///
    /// Idempotent: reversing twice returns the same reversal, and an explicit `date` other than that reversal's is refused,
    /// also when two reversals race. A reversal, a hold's entry and a year-end close are not reversed, and a revaluation not
    /// while a later one stands. A reversal may take a `never_negative` balance below zero: the books must be able to say what
    /// really happened, and a check of the books reports it.
    pub async fn reverse(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        entry: &Entry,
        reason: &str,
        actor: Option<&Reference>,
        date: Option<Date>,
    ) -> Result<Entry> {
        let mut conn = conn.into();
        let mut tx = conn.begin().await?;
        let result = self.reverse_in(&mut tx.conn(), &ledger.id, &entry.id, reason, actor, date).await;
        tx.end(result).await
    }

    async fn reverse_in(
        &self,
        conn: &mut Conn<'_>,
        ledger_id: &str,
        entry_id: &str,
        reason: &str,
        actor: Option<&Reference>,
        date: Option<Date>,
    ) -> Result<Entry> {
        let refuse = |message: String| Err(Error::CannotReverse(message));
        // Before its date is chosen: a close that commits in between would refuse that date.
        let ledger = &ledgers::lock_shared(conn, ledger_id).await?;
        let Some(original) = entries::find(conn, &ledger.id, entry_id).await? else {
            return refuse(format!("Entry {entry_id} is not an entry of ledger {}.", ledger.id));
        };
        if original.is_reversal {
            return refuse("A reversal cannot itself be reversed; post the correct entry instead.".into());
        }
        if original.source.kind == FISCAL_YEAR_SOURCE {
            return refuse(
                "A year-end close is not reversed: post the adjustment and run post_year_end_close() again.".into(),
            );
        }
        if is_hold_purpose(&original.purpose) {
            return refuse(
                "A hold's entries are not reversed: release a hold to cancel it, and record a payout that failed after \
                 settle() as an entry of its own."
                    .into(),
            );
        }
        text::assert_storable(reason, "A reversal reason", None)?;
        let reason = text::trim(reason);
        if reason.is_empty() {
            return refuse("A reversal needs a reason.".into());
        }
        let label = original.number.as_ref().unwrap_or(&original.id);

        // Never before the original: reports between the two dates would show the undoing of an event that had not happened
        // yet.
        let day = match date {
            // The mirror is adjusting when the original is, so a soft-closed period still takes the reversal of an adjustment
            // on its own date.
            None if self.accepts(conn, ledger, original.entry_date, original.is_adjustment).await? => {
                original.entry_date
            }
            None => original.entry_date.max(self.today(ledger)?),
            Some(day) => {
                let day = dates::storable(day)?;
                if day < original.entry_date {
                    return refuse(format!(
                        "A reversal is dated on or after its original ({}), not on {day}.",
                        original.entry_date
                    ));
                }
                self.assert_not_too_far_ahead(ledger, day)?;
                day
            }
        };
        let description = format!("Reversal of {label}: {reason}");
        if description.chars().count() > MAX_TEXT {
            return refuse(format!("A reversal description has at most {MAX_TEXT} characters; shorten the reason."));
        }

        let transfers = mirror(conn, &original.id).await?;
        let reversal = self
            .post_system(
                conn,
                ledger,
                &SystemEntry {
                    source: Reference::new(REVERSAL_SOURCE, &original.id),
                    purpose: "reversal".into(),
                    date: day,
                    description,
                    body: Body::Transfers(transfers),
                    adjusting: original.is_adjustment,
                    actor: actor.cloned(),
                    reverses_entry_id: Some(original.id.clone()),
                    meta: None,
                },
            )
            .await?;
        // Checked on the result, not before posting: a reversal that won a race (or was posted earlier) is returned by the
        // idempotent replay, whose fingerprint leaves the date out.
        if date.is_some() && reversal.entry_date != day {
            return refuse(format!(
                "Entry {label} was already reversed by {} on {}.",
                reversal.id, reversal.entry_date
            ));
        }
        Ok(reversal)
    }

    /// The entry with this id in the ledger, or `None`.
    pub async fn entry(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger, id: &str) -> Result<Option<Entry>> {
        entries::find(&mut conn.into(), &ledger.id, id).await
    }

    /// The journal: the ledger's entries dated from `from` to `to` (both included), by date, then in the order they were
    /// made, at most `limit`. For the next page give the last entry of this one as `after`.
    pub async fn journal(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        from: Date,
        to: Date,
        after: Option<&Entry>,
        limit: u32,
    ) -> Result<Vec<Entry>> {
        let (mut conn, range) = (conn.into(), dates::range(from, to)?);
        ledgers::must_exist(&mut conn, &ledger.id).await?;
        entries::journal(&mut conn, &ledger.id, range, after, limit).await
    }

    /// The entry posted for this document and purpose, or `None`.
    pub async fn find_entry(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        source: &(impl AsReference + ?Sized),
        purpose: &str,
    ) -> Result<Option<Entry>> {
        let source = source.as_reference();
        entries::find_by_key(&mut conn.into(), &ledger.id, &source, purpose).await
    }

    /// The transfers of an entry, in order.
    pub async fn transfers(&self, conn: impl Into<Conn<'_>>, entry: &Entry) -> Result<Vec<Transfer>> {
        entries::transfers(&mut conn.into(), &entry.id).await
    }

    /// The entry that reverses this one, or `None`.
    pub async fn reversal_of(&self, conn: impl Into<Conn<'_>>, entry: &Entry) -> Result<Option<Entry>> {
        entries::reversal_of(&mut conn.into(), &entry.id).await
    }

    async fn post_once(&self, conn: &mut Conn<'_>, ledger: &Ledger, posting: Posting<'_>) -> Result<Entry> {
        let Posting { source, purpose, .. } = posting;
        if let Some(existing) = entries::find_by_key(conn, &ledger.id, source, purpose).await? {
            return replay(conn, ledger, existing, posting).await;
        }
        let mut tx = conn.begin().await?;
        let written = self.write(&mut tx.conn(), &ledger.id, posting).await;
        let error = match tx.end(written).await {
            Err(error) if error.is_unique_violation() => error,
            result => return result,
        };
        // Another transaction posted the same key and won the race. Our savepoint (or transaction) is rolled back; answer with
        // the winner.
        if let Some(existing) = entries::find_by_key(conn, &ledger.id, source, purpose).await? {
            return replay(conn, ledger, existing, posting).await;
        }
        if let Some(reversed) = posting.reverses
            && let Some(by) = entries::reversal_of(conn, reversed).await?
        {
            return Err(Error::CannotReverse(format!("Entry {reversed} was already reversed by {}.", by.id)));
        }
        // Under REPEATABLE READ the winner is invisible to this snapshot: the caller must retry its transaction.
        Err(error)
    }

    /// In the lock order: the ledger (shared), the accounts, the reversed entry, the counters, the period, the balance locks.
    async fn write(&self, conn: &mut Conn<'_>, ledger_id: &str, posting: Posting<'_>) -> Result<Entry> {
        let ledger = &ledgers::lock_shared(conn, ledger_id).await?;
        // The period checks below are plain reads. Where a REPEATABLE READ snapshot is stale, PostgreSQL's entry guard locks
        // the period and fails to serialize.
        conn.assert_foreign_keys().await?;
        let paired;
        let (transfers, ordinary) = match posting.content {
            Content::Draft(draft) => {
                paired = resolve::pair(&self.resolve(conn, ledger, draft).await?)?;
                (paired.as_slice(), true)
            }
            Content::System(SystemEntry { body: Body::Lines(lines), .. }) => {
                resolve::assert_balanced(lines)?;
                paired = resolve::pair(lines)?;
                (paired.as_slice(), false)
            }
            Content::System(SystemEntry { body: Body::Transfers(transfers), .. }) => (transfers.as_slice(), false),
        };
        if transfers.is_empty() {
            return Err(Error::InvalidEntry("An entry needs at least one transfer.".into()));
        }
        resolve::assert_not_too_many(transfers)?;

        let codes: BTreeSet<&str> =
            transfers.iter().flat_map(|t| [&t.debit, &t.credit]).map(|line| line.account_code.as_str()).collect();
        let accounts = accounts::lock_shared(conn, &ledger.id, codes).await?;

        if let Some(id) = posting.reverses {
            self.assert_reversible(conn, ledger, id, posting.date).await?;
        }

        let calendar = self.calendar(ledger)?;
        let fiscal_year = calendar.fiscal_year(&calendar.key(posting.date)?)?;
        let number = match self.series_of_year(conn, ledger, &fiscal_year).await? {
            Some(series) => {
                let value = sequences::take(conn, &ledger.id, &format!("{JOURNAL}{series}"), &fiscal_year).await?;
                Some(format_number(&series, &fiscal_year, value)?)
            }
            None => None,
        };

        let period = self.period_for_posting(conn, ledger, posting.date, posting.adjusting).await?;

        let guarded = if ordinary { decreased_never_negative(&accounts, transfers) } else { BTreeMap::new() };
        for (account_id, currency, party_key) in guarded.keys() {
            // In a fixed order: no deadlock between two transactions that post one entry each. A transaction that posts several
            // entries holds each entry's locks until it commits, so two such transactions can deadlock (when numbering is off,
            // which would otherwise make them wait for each other earlier); the database aborts one, and it is retried.
            sequences::lock_balance(conn, account_id, currency, party_key).await?;
        }

        let id = self.new_entry_id(conn, &ledger.id, &posting.source.kind).await?;
        let new = entries::NewEntry {
            id: &id,
            ledger_id: &ledger.id,
            period_id: &period.id,
            number: number.as_deref(),
            entry_date: posting.date,
            description: text::trim(posting.description),
            source: posting.source,
            purpose: posting.purpose,
            fingerprint: &posting.fingerprint(&ledger.base_currency),
            // At most MAX_TRANSFERS.
            transfer_count: i64::try_from(transfers.len()).unwrap_or(i64::MAX),
            is_adjustment: posting.adjusting,
            reverses_entry_id: posting.reverses,
            actor: posting.actor,
            meta: posting.meta,
            created_at: self.now(),
        };
        entries::insert(conn, &new).await?;
        let account_id = |line: &ResolvedLine| match accounts.get(&line.account_code) {
            Some(account) => Ok(account.id.as_str()),
            None => Err(Error::InvalidEntry(format!("Unknown account {}.", line.account_code))),
        };
        let rows: Vec<entries::NewTransfer<'_>> = transfers
            .iter()
            .map(|transfer| {
                Ok(entries::NewTransfer {
                    transfer,
                    debit_account_id: account_id(&transfer.debit)?,
                    credit_account_id: account_id(&transfer.credit)?,
                })
            })
            .collect::<Result<_>>()?;
        entries::insert_transfers(conn, &id, &ledger.id, posting.date, &ledger.base_currency, &rows).await?;

        // Checked after writing, under the balance locks taken above: the derived balance now includes this entry and every
        // committed one. It must hold on the entry's date and on every later date, so neither a backdated decrease nor a
        // future-dated deposit can hide a shortfall.
        for balance in guarded.values() {
            assert_not_negative(conn, ledger, balance, posting.date).await?;
        }

        let stored = entries::find(conn, &ledger.id, &id).await?;
        let stored = stored.ok_or(Error::Database(sqlx::Error::RowNotFound))?;
        Ok(Entry { was_recently_created: true, ..stored })
    }

    /// Locks the entry to reverse, and refuses a revaluation that a later one stands on.
    async fn assert_reversible(&self, conn: &mut Conn<'_>, ledger: &Ledger, id: &str, date: Date) -> Result<()> {
        let reversed = match entries::lock(conn, id).await? {
            Some(entry) if entry.ledger_id == ledger.id => entry,
            _ => return Err(Error::CannotReverse("The entry to reverse does not exist in this ledger.".into())),
        };
        if reversed.source.kind != REVALUATION_SOURCE {
            return Ok(());
        }
        // A revaluation holds the ledger exclusively, so under this shared lock a later run is either committed and seen, or
        // waits.
        conn.assert_read_committed("Reversing a revaluation").await?;
        let standing =
            self.revaluation_standing_after(conn, ledger, reversed.entry_date, Some(&reversed), date).await?;
        if standing.is_some() {
            // Like revaluing before a standing run: it would shift the book values that later run already brought to target.
            return Err(Error::CannotReverse(
                "A later revaluation stands on top of this one; reverse the later revaluation first.".into(),
            ));
        }
        Ok(())
    }

    /// The first revaluation of the ledger after `day` (and, on `day` itself, after the entry `after`), that still stands on
    /// some date on or after `from`. A revaluation stands from its own date until its reversal's date: one reversed on its own
    /// date never stood, one reversed later stood in between, and its target there was measured against the book values a
    /// change effective from `from` would shift.
    pub(crate) async fn revaluation_standing_after(
        &self,
        conn: &mut Conn<'_>,
        ledger: &Ledger,
        day: Date,
        after: Option<&Entry>,
        from: Date,
    ) -> Result<Option<Entry>> {
        let later = entries::revaluations_after(conn, &ledger.id, day, after.map(|e| e.id.as_str())).await?;
        Ok(later
            .into_iter()
            .find(|(entry, reversed_on)| reversed_on.is_none_or(|on| on > entry.entry_date.max(from)))
            .map(|(entry, _)| entry))
    }

    /// Whether and in which series a fiscal year is numbered is fixed by its first posting, so the year's late entries (the
    /// year-end close, adjustments, reversals) follow it after the numbering settings change for the next year. First postings
    /// of a year wait for each other on a counter every setting shares ([`JOURNAL`] alone), so two processes with different
    /// settings cannot both start the year. `None`: the year is not numbered.
    ///
    /// Every read is an indexed lookup, whatever the size of the year: the row of that counter says whether the year has
    /// started.
    async fn series_of_year(&self, conn: &mut Conn<'_>, ledger: &Ledger, fiscal_year: &str) -> Result<Option<String>> {
        // The row commits with the year's first posting, so once it is seen that posting's number is too. Read the other way
        // round, a first posting that commits in between would leave this entry unnumbered.
        let started = sequences::next_value(conn, &ledger.id, JOURNAL, fiscal_year).await?.is_some()
            // Above 1: a first posting that held the lock committed while this one waited for it.
            || sequences::take(conn, &ledger.id, JOURNAL, fiscal_year).await? > 1;
        if started {
            let series = sequences::series_of(conn, &ledger.id, fiscal_year).await?;
            return Ok(series
                .iter()
                .filter_map(|series| series.strip_prefix(JOURNAL))
                .find(|series| !series.is_empty())
                .map(Into::into));
        }
        if !self.config().numbering_enabled {
            return Ok(None);
        }
        let series = &self.config().numbering_series;
        assert_series(series)?;
        // Room for ten digits in the 32-character number column.
        if format_number(series, fiscal_year, 0)?.chars().count() > 32 - 4 {
            return Err(Error::InvalidArgument(format!(
                "Config::numbering_series '{series}' is too long: {series}-{fiscal_year}-<number> must fit 32 characters with \
                 room for ten digits."
            )));
        }
        if let Some(next) = sequences::next_value(conn, &ledger.id, series, fiscal_year).await? {
            return Err(Error::InvalidEntry(format!(
                "Counter {series}/{fiscal_year} already issued {} numbers to other documents; a fiscal year's entries are \
                 numbered in a series of their own (Config::numbering_series).",
                next.saturating_sub(1)
            )));
        }
        Ok(Some(series.clone()))
    }

    /// Revaluation checks (same-day runs, reversals against a later run) read "written after a revaluation" as a larger entry
    /// id. A ULID is made before commit on the writer's clock, so two hosts (or one millisecond) can invert that; the ledger
    /// lock cannot. A revaluation holds the ledger exclusively, so it sorts after every entry of the ledger, and every other
    /// entry after every revaluation.
    async fn new_entry_id(&self, conn: &mut Conn<'_>, ledger_id: &str, source_type: &str) -> Result<String> {
        let floor = entries::max_id(conn, ledger_id, source_type != REVALUATION_SOURCE).await?;
        IDS.next_above(floor.as_deref())
    }

    /// The lines of a draft with their side decided, checked, and balanced by the exchange account. See
    /// [`resolve`](crate::domain::resolve) for the rules.
    async fn resolve(&self, conn: &mut Conn<'_>, ledger: &Ledger, draft: &EntryDraft) -> Result<Vec<ResolvedLine>> {
        // `for share`: a concurrent change of an account's rules (allowed only while it has no transfers) waits for this
        // posting, which then sees the rules it was posted under, and the change is refused.
        let codes: BTreeSet<&str> = draft.lines().iter().map(|l| l.account.code.as_str()).collect();
        let accounts = accounts::lock_shared(conn, &ledger.id, codes).await?;
        let foreign: HashSet<&String> = draft
            .lines()
            .iter()
            .filter_map(|l| l.currency.as_ref())
            .chain(draft.exchange_results().iter().map(|r| &r.currency))
            .filter(|currency| **currency != ledger.base_currency)
            .collect();
        let foreign: Vec<String> = foreign.into_iter().cloned().collect();
        let defined = currencies::defined(conn, &foreign).await?;

        let mut lines = resolve::written_lines(ledger, draft, &accounts, &defined)?;
        if !draft.exchange_results().is_empty() {
            let exchange = self.exchange_account(conn, ledger).await.map(|account| account.code);
            resolve::add_exchange_results(&mut lines, ledger, draft, &defined, exchange)?;
        }
        let (groups, open) = resolve::check_balance(
            &lines,
            &ledger.base_currency,
            self.config().max_line_amount,
            draft.restated_accounts(),
        )?;
        let exchange = match open {
            true => Some(self.exchange_account(conn, ledger).await.map(|account| account.code)),
            false => None,
        };
        resolve::add_exchange_lines(lines, &groups, ledger, exchange)
    }

    /// The ledger's exchange account, checked to be usable for every currency. Share-locked like the accounts of the lines, so
    /// it cannot be archived or changed between this check and the write.
    pub(crate) async fn exchange_account(&self, conn: &mut Conn<'_>, ledger: &Ledger) -> Result<Account> {
        let Some(code) = &ledger.exchange_account else {
            return Err(Error::InvalidEntry(resolve::NO_EXCHANGE_ACCOUNT.into()));
        };
        // Revenue or expense: its base balance is the exchange result, which the year-end close sweeps into retained earnings.
        accounts::rules_by_code(conn, &ledger.id, code, Lock::Shared)
            .await?
            .filter(|a| {
                !a.account_type.is_permanent()
                    && a.rules.is_postable
                    && a.rules.fixed_currency.is_none()
                    && a.rules.parties != PartyRule::Required
                    && !a.is_archived()
                    && !a.rules.never_negative
                    && !a.revaluable
            })
            .ok_or_else(|| {
                Error::InvalidEntry(format!(
                    "Exchange account {code} must exist in this ledger, be a revenue or expense account, be postable, take every \
                     currency, need no party, allow negative balances, not be revaluable and not be archived."
                ))
            })
    }

    fn validate(&self, ledger: &Ledger, draft: &EntryDraft) -> Result<()> {
        assert_description(draft.description())?;
        let too_long = |memo: &String| memo.chars().count() > MAX_TEXT;
        if draft.lines().iter().filter_map(|l| l.memo.as_ref()).any(too_long) {
            return Err(Error::InvalidEntry(format!("A line memo has at most {MAX_TEXT} characters.")));
        }
        self.assert_not_too_far_ahead(ledger, draft.date())
    }
}

fn assert_description(description: &str) -> Result<()> {
    let length = text::trim(description).chars().count();
    if length == 0 || length > MAX_TEXT {
        return Err(Error::InvalidEntry(format!("An entry needs a description of at most {MAX_TEXT} characters.")));
    }
    Ok(())
}

/// The entry posted before, if it is the same one.
async fn replay(conn: &mut Conn<'_>, ledger: &Ledger, existing: Entry, posting: Posting<'_>) -> Result<Entry> {
    if existing.fingerprint == posting.fingerprint(&ledger.base_currency) {
        return Ok(existing);
    }
    // The base currency may have changed since the caller loaded the ledger; the entry was written with the stored one.
    let stored = ledgers::find(conn, &ledger.id).await?;
    if stored.is_some_and(|ledger| existing.fingerprint == posting.fingerprint(&ledger.base_currency)) {
        return Ok(existing);
    }
    Err(Error::IdempotencyConflict(format!(
        "{}#{} ({}) was already posted as entry {} with different lines.",
        existing.source.kind, existing.source.id, existing.purpose, existing.id
    )))
}

/// The stored transfers of an entry with their sides swapped.
async fn mirror(conn: &mut Conn<'_>, entry_id: &str) -> Result<Vec<PairedTransfer>> {
    let stored = entries::transfers(conn, entry_id).await?;
    let ids: BTreeSet<&String> = stored.iter().flat_map(|t| [&t.debit_account_id, &t.credit_account_id]).collect();
    let ids: Vec<String> = ids.into_iter().cloned().collect();
    let codes = accounts::codes(conn, &ids).await?;
    let code = |id: &String| codes.get(id).cloned().ok_or(Error::Database(sqlx::Error::RowNotFound));
    stored
        .into_iter()
        .map(|t| {
            let negated = |amount: i64| {
                amount.checked_neg().ok_or_else(|| Error::InvalidEntry("Amounts overflow a 64-bit integer.".into()))
            };
            let debit = ResolvedLine {
                account_code: code(&t.credit_account_id)?,
                currency: t.currency.clone(),
                amount: t.amount,
                base_amount: t.base_amount,
                party: t.credit_party,
                memo: t.credit_memo,
                kind: t.kind,
            };
            let credit = ResolvedLine {
                account_code: code(&t.debit_account_id)?,
                currency: t.currency.clone(),
                amount: negated(t.amount)?,
                base_amount: negated(t.base_amount)?,
                party: t.debit_party,
                memo: t.debit_memo,
                kind: t.kind,
            };
            Ok(PairedTransfer {
                debit,
                credit,
                currency: t.currency,
                amount: t.amount,
                base_amount: t.base_amount,
                kind: t.kind,
            })
        })
        .collect()
}

/// Every `never_negative` balance these transfers decrease, by account id, currency and party key: the order they are locked
/// in.
fn decreased_never_negative<'a>(
    accounts: &'a BTreeMap<String, Account>,
    transfers: &'a [PairedTransfer],
) -> BTreeMap<(&'a str, &'a str, String), Guarded<'a>> {
    let mut guarded = BTreeMap::new();
    for t in transfers.iter().filter(|t| t.amount != 0) {
        for (line, is_debit) in [(&t.debit, true), (&t.credit, false)] {
            let Some(account) = accounts.get(&line.account_code) else {
                continue;
            };
            if account.rules.never_negative && account.increases_on_debit() != is_debit {
                guarded.insert(
                    (account.id.as_str(), t.currency.as_str(), line.party_key()),
                    Guarded { account, currency: &t.currency, party: line.party.as_ref() },
                );
            }
        }
    }
    guarded
}

/// The lowest units of the balance at the end of `from` or of any later day with rows.
async fn assert_not_negative(conn: &mut Conn<'_>, ledger: &Ledger, balance: &Guarded<'_>, from: Date) -> Result<()> {
    let Guarded { account, currency, party } = *balance;
    let scope = Scope {
        ledger_id: &ledger.id,
        as_of: None,
        account_id: Some(&account.id),
        parties: party.map_or(Parties::Without, Parties::One),
        currency: Some(currency),
    };
    let mut lowest = i64::MAX;
    for units in balances::running_units(conn, &scope, from).await? {
        lowest = lowest.min(account.natural(units)?);
    }
    if lowest >= 0 {
        return Ok(());
    }
    Err(Error::InsufficientBalance(Box::new(InsufficientBalance {
        account_code: account.code.clone(),
        currency: currency.into(),
        party: party.cloned(),
        lowest,
        date: from,
    })))
}
