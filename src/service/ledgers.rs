//! Ledgers: creating, changing and erasing them.

use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::accounting::Accounting;
use super::ids::IDS;
use crate::db::accounts::{self, Lock};
use crate::db::{Conn, currencies, entries, ledgers, periods};
use crate::domain::ledger::Ledger;
use crate::domain::reference::{AsReference, Reference};
use crate::domain::{dates, text};
use crate::error::{Error, Result};

/// A ledger to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLedger {
    name: String,
    base_currency: String,
    starts_on: Date,
    timezone: String,
    owner: Option<Reference>,
    calendar: Option<String>,
    fiscal_year_start_month: Option<u8>,
    exchange_account: Option<String>,
}

impl NewLedger {
    /// - `base_currency`: the currency the books balance and report in (IAS 21 "functional currency"); define it first.
    /// - `starts_on`: the books start. No entry is dated before it, and closes never reach behind it. Years too early means
    ///   closing every empty month in between first.
    /// - `timezone`: the ledger's business day, as an IANA name such as "Europe/Berlin" or "UTC". It decides what today is,
    ///   how far ahead an entry may be dated and when a period has ended.
    pub fn new(
        name: impl Into<String>,
        base_currency: impl Into<String>,
        starts_on: Date,
        timezone: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            base_currency: base_currency.into(),
            starts_on,
            timezone: timezone.into(),
            owner: None,
            calendar: None,
            fiscal_year_start_month: None,
            exchange_account: None,
        }
    }

    /// The record of your application it belongs to.
    pub fn owner(mut self, owner: &(impl AsReference + ?Sized)) -> Self {
        self.owner = Some(owner.as_reference());
        self
    }

    /// The name of its period calendar. Default: [`Config::calendar`](crate::Config::calendar).
    pub fn calendar(mut self, name: impl Into<String>) -> Self {
        self.calendar = Some(name.into());
        self
    }

    /// Default: [`Config::fiscal_year_start_month`](crate::Config::fiscal_year_start_month).
    pub fn fiscal_year_start_month(mut self, month: u8) -> Self {
        self.fiscal_year_start_month = Some(month);
        self
    }

    /// The code of its exchange account. Default: [`Config::exchange_account`](crate::Config::exchange_account).
    pub fn exchange_account(mut self, code: impl Into<String>) -> Self {
        self.exchange_account = Some(code.into());
        self
    }
}

/// What to change of a ledger. The settings give its rows their meaning, so each is fixed at some point:
///
/// - base currency and timezone once an entry exists;
/// - the books start once a period is hard-closed, and it never moves past an entry;
/// - calendar and fiscal year start once a period row exists;
/// - the exchange account once it holds a transfer; only an unused account becomes one.
///
/// Later changes are [`Error::ImmutableRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use]
pub struct LedgerChange {
    name: Option<String>,
    owner: Option<Option<Reference>>,
    base_currency: Option<String>,
    timezone: Option<String>,
    starts_on: Option<Date>,
    calendar: Option<String>,
    fiscal_year_start_month: Option<u8>,
    exchange_account: Option<Option<String>>,
}

impl LedgerChange {
    /// Changes nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Another name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Another owner, or none.
    pub fn owner(mut self, owner: Option<&Reference>) -> Self {
        self.owner = Some(owner.cloned());
        self
    }

    /// Another base currency.
    pub fn base_currency(mut self, code: impl Into<String>) -> Self {
        self.base_currency = Some(code.into());
        self
    }

    /// Another timezone.
    pub fn timezone(mut self, name: impl Into<String>) -> Self {
        self.timezone = Some(name.into());
        self
    }

    /// Another books start.
    pub fn starts_on(mut self, day: Date) -> Self {
        self.starts_on = Some(day);
        self
    }

    /// Another calendar.
    pub fn calendar(mut self, name: impl Into<String>) -> Self {
        self.calendar = Some(name.into());
        self
    }

    /// Another first month of the fiscal year.
    pub fn fiscal_year_start_month(mut self, month: u8) -> Self {
        self.fiscal_year_start_month = Some(month);
        self
    }

    /// Another exchange account, or none.
    pub fn exchange_account(mut self, code: Option<&str>) -> Self {
        self.exchange_account = Some(code.map(Into::into));
        self
    }

    fn apply(&self, stored: &Ledger) -> Ledger {
        fn or<T: Clone>(new: &Option<T>, old: &T) -> T {
            new.as_ref().unwrap_or(old).clone()
        }
        Ledger {
            id: stored.id.clone(),
            name: or(&self.name, &stored.name),
            owner: or(&self.owner, &stored.owner),
            base_currency: or(&self.base_currency, &stored.base_currency),
            timezone: or(&self.timezone, &stored.timezone),
            starts_on: or(&self.starts_on, &stored.starts_on),
            calendar: or(&self.calendar, &stored.calendar),
            fiscal_year_start_month: or(&self.fiscal_year_start_month, &stored.fiscal_year_start_month),
            exchange_account: or(&self.exchange_account, &stored.exchange_account),
            created_at: stored.created_at,
            updated_at: stored.updated_at,
        }
    }
}

fn settings(ledger: &Ledger) -> (&str, &str, Date, &str, u8, Option<&str>) {
    (
        &ledger.base_currency,
        &ledger.timezone,
        ledger.starts_on,
        &ledger.calendar,
        ledger.fiscal_year_start_month,
        ledger.exchange_account.as_deref(),
    )
}

/// An IANA name spelled as in the database, of a place or "UTC": what PHP lists. An alias such as "EST" or "utc" names no
/// place, or is written in more than one way.
fn assert_timezone(name: &str) -> Result<()> {
    const AREAS: [&str; 10] =
        ["Africa", "America", "Antarctica", "Arctic", "Asia", "Atlantic", "Australia", "Europe", "Indian", "Pacific"];
    let listed = name == "UTC" || name.split_once('/').is_some_and(|(area, _)| AREAS.contains(&area));
    if listed && TimeZone::get(name).is_ok_and(|zone| zone.iana_name() == Some(name)) {
        return Ok(());
    }
    Err(Error::InvalidArgument(format!("Unknown timezone {name}.")))
}

fn gone(id: &str) -> Error {
    Error::LedgerNotFound(format!("Ledger {id} does not exist; it may have been purged."))
}

impl Accounting {
    /// Creates a ledger: one set of books.
    pub async fn create_ledger(&self, conn: impl Into<Conn<'_>>, new: &NewLedger) -> Result<Ledger> {
        let mut conn = conn.into();
        currencies::decimals(&mut conn, &new.base_currency).await?;
        let exchange_account = new.exchange_account.as_ref().or(self.config().exchange_account.as_ref());
        if let Some(code) = exchange_account {
            text::assert_storable(code, "An exchange account code", Some(32))?;
        }
        if let Some(owner) = &new.owner {
            owner.assert_storable("A ledger owner")?;
        }
        let ledger = Ledger {
            id: IDS.next()?,
            name: new.name.clone(),
            owner: new.owner.clone(),
            base_currency: new.base_currency.clone(),
            timezone: new.timezone.clone(),
            starts_on: dates::storable(new.starts_on)?,
            calendar: new.calendar.as_ref().unwrap_or(&self.config().calendar).clone(),
            fiscal_year_start_month: new.fiscal_year_start_month.unwrap_or(self.config().fiscal_year_start_month),
            exchange_account: exchange_account.cloned(),
            created_at: None,
            updated_at: None,
        };
        text::assert_storable(&ledger.name, "A ledger name", Some(255))?;
        text::assert_not_blank(&ledger.name, "A ledger name")?;
        self.calendar(&ledger)?.key(ledger.starts_on)?; // refuses a start the calendar cannot name
        assert_timezone(&ledger.timezone)?;
        let mut tx = conn.begin().await?;
        let inserted = ledgers::insert(&mut tx.conn(), &ledger, self.now()).await;
        tx.end(inserted).await?;
        ledgers::find(&mut conn, &ledger.id).await?.ok_or_else(|| gone(&ledger.id))
    }

    /// The ledger with this id, or `None`.
    pub async fn ledger(&self, conn: impl Into<Conn<'_>>, id: &str) -> Result<Option<Ledger>> {
        ledgers::find(&mut conn.into(), id).await
    }

    /// Every ledger, by id (the order they were created in).
    pub async fn ledgers(&self, conn: impl Into<Conn<'_>>) -> Result<Vec<Ledger>> {
        ledgers::all(&mut conn.into()).await
    }

    /// Changes a ledger and returns it as stored. A change of settings waits for postings in flight, and
    /// from then on new ones wait for it. See [`LedgerChange`] for what is fixed when.
    pub async fn update_ledger(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        change: &LedgerChange,
    ) -> Result<Ledger> {
        let mut conn = conn.into();
        let mut tx = conn.begin().await?;
        let result = self.update_ledger_in(&mut tx.conn(), &ledger.id, change).await;
        tx.end(result).await
    }

    async fn update_ledger_in(&self, conn: &mut Conn<'_>, id: &str, change: &LedgerChange) -> Result<Ledger> {
        let stored = ledgers::find(conn, id).await?.ok_or_else(|| gone(id))?;
        let wanted = change.apply(&stored);
        self.assert_storable_change(&stored, &wanted)?;
        if wanted == stored {
            return Ok(stored); // no lock, and `updated_at` stays
        }
        if settings(&wanted) == settings(&stored) {
            // Applied to the row as it is after the wait for its lock: another change may have committed meanwhile.
            let stored = ledgers::lock_row(conn, id).await?;
            let wanted = change.apply(&stored);
            if settings(&wanted) == settings(&stored) {
                ledgers::update_labels(conn, &wanted, self.now()).await?;
                return ledgers::find(conn, id).await?.ok_or_else(|| gone(id));
            }
        }
        // The checks below must see an entry, period or transfer committed meanwhile.
        conn.assert_read_committed("Changing a ledger's settings").await?;
        // Postings share-lock the ledger: wait for one in flight, so its rows are seen, and keep new ones out until this
        // change commits.
        let stored = ledgers::lock_exclusive(conn, id).await?;
        let wanted = change.apply(&stored);
        assert_settings_changeable(conn, &stored, &wanted).await?;
        if wanted.base_currency != stored.base_currency {
            currencies::decimals(conn, &wanted.base_currency).await?; // an unknown one is refused by name, not by a foreign key
        }
        ledgers::update(conn, &wanted, self.now()).await?;
        ledgers::find(conn, id).await?.ok_or_else(|| gone(id))
    }

    fn assert_storable_change(&self, stored: &Ledger, wanted: &Ledger) -> Result<()> {
        if wanted.name != stored.name {
            text::assert_storable(&wanted.name, "A ledger name", Some(255))?;
            text::assert_not_blank(&wanted.name, "A ledger name")?;
        }
        if wanted.owner != stored.owner
            && let Some(owner) = &wanted.owner
        {
            owner.assert_storable("A ledger owner")?;
        }
        if (&wanted.calendar, wanted.fiscal_year_start_month) != (&stored.calendar, stored.fiscal_year_start_month) {
            self.calendar(wanted)?;
        }
        if (&wanted.calendar, wanted.starts_on) != (&stored.calendar, stored.starts_on) {
            self.calendar(wanted)?.key(dates::storable(wanted.starts_on)?)?;
        }
        if wanted.timezone != stored.timezone {
            assert_timezone(&wanted.timezone)?;
        }
        if wanted.exchange_account != stored.exchange_account
            && let Some(code) = &wanted.exchange_account
        {
            text::assert_storable(code, "An exchange account code", Some(32))?;
        }
        Ok(())
    }

    /// Erases a ledger and everything in it.
    ///
    /// Check your legal retention duty first: books must usually be kept for years, and erasure normally means anonymizing
    /// parties, not deleting the ledger. The crate keeps no trace of a purge: log who ran it, and why, in your application.
    ///
    /// It waits for postings in flight (once it runs, new ones wait for it), and a ledger that no longer exists is refused. One
    /// transaction, sized by the ledger's rows. Rows of yours that reference the ledger's rows (foreign keys to entries)
    /// must go first: delete them and call this inside one outer transaction, since a partial purge is refused at commit.
    pub async fn purge_ledger(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger) -> Result<()> {
        let mut conn = conn.into();
        let mut tx = conn.begin().await?;
        let result = purge(&mut tx.conn(), &ledger.id).await;
        tx.end(result).await
    }
}

async fn purge(conn: &mut Conn<'_>, id: &str) -> Result<()> {
    // The posting and close lock, exclusively: postings share it.
    ledgers::lock_exclusive(conn, id).await?;
    // A posting that committed during that wait must be erased too.
    conn.assert_read_committed("A purge").await?;
    ledgers::purge(conn, id).await
}

/// Base currency and timezone give every stored amount and date its meaning: fixed once an entry exists. The books start
/// moves while no period is hard-closed, never past an entry. Calendar and fiscal year start are fixed once a period row
/// (which stores their bounds) exists. The exchange account is fixed once it holds a transfer.
async fn assert_settings_changeable(conn: &mut Conn<'_>, stored: &Ledger, wanted: &Ledger) -> Result<()> {
    let refuse = |message: String| Err(Error::ImmutableRecord(message));
    let id = &stored.id;
    if (&wanted.base_currency, &wanted.timezone) != (&stored.base_currency, &stored.timezone)
        && entries::any(conn, id).await?
    {
        return refuse("A ledger with entries keeps its base currency and timezone.".into());
    }
    if wanted.starts_on != stored.starts_on {
        if periods::any_closed(conn, id).await? {
            return refuse("A ledger with a hard-closed period keeps its books start.".into());
        }
        if entries::any_before(conn, id, wanted.starts_on).await? {
            return refuse("The books start cannot move past an entry.".into());
        }
    }
    if (&wanted.calendar, wanted.fiscal_year_start_month) != (&stored.calendar, stored.fiscal_year_start_month)
        && periods::any(conn, id).await?
    {
        return refuse("A ledger with periods keeps its calendar and fiscal year start.".into());
    }
    if wanted.exchange_account != stored.exchange_account {
        if let Some(old) = &stored.exchange_account
            && is_used(conn, id, old).await?
        {
            return refuse(format!("Exchange account {old} has transfers; it stays the exchange account."));
        }
        if let Some(new) = &wanted.exchange_account
            && is_used(conn, id, new).await?
        {
            // Its ordinary rows would read as direct writes to the exchange account.
            return refuse(format!(
                "Account {new} has transfers; only an unused account becomes the exchange account."
            ));
        }
    }
    Ok(())
}

async fn is_used(conn: &mut Conn<'_>, ledger_id: &str, code: &str) -> Result<bool> {
    match accounts::rules_by_code(conn, ledger_id, code, Lock::None).await? {
        Some(account) => accounts::is_used(conn, &account.id).await,
        None => Ok(false),
    }
}
