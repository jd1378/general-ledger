//! The entry point of the crate.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::clock::{Clock, SystemClock};
use crate::config::Config;
use crate::domain::calendar::{JalaliMonthlyCalendar, MonthlyCalendar, PeriodCalendar};
use crate::domain::ledger::Ledger;
use crate::domain::ulid::UlidGenerator;
use crate::error::{Error, Result};
use crate::service::invariants::Invariant;

type BuildCalendar = Arc<dyn Fn(u8) -> Result<Box<dyn PeriodCalendar>> + Send + Sync>;

/// The books: every operation is a method of this. It holds settings, a clock and the registered calendars, no connection
/// and no state of the books, so one instance serves every ledger and a clone is cheap.
///
/// ```no_run
/// # async fn example(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
/// use general_ledger::{Accounting, AccountType, ChartAccount, Config, EntryDraft, NewLedger, Reference};
/// use jiff::civil::date;
///
/// let accounting = Accounting::new(Config::default());
/// let mut tx = pool.begin().await?;
///
/// general_ledger::install(&mut tx).await?;
/// accounting.define_currency(&mut tx, "USD", 2, None).await?;
/// let ledger = accounting.create_ledger(&mut tx, &NewLedger::new("Books", "USD", date(2026, 1, 1), "UTC")).await?;
/// accounting
///     .seed_chart(
///         &mut tx,
///         &ledger,
///         &[
///             ChartAccount::new("1100", "Cash", AccountType::Asset),
///             ChartAccount::new("4000", "Sales", AccountType::Revenue),
///         ],
///     )
///     .await?;
///
/// let sale = EntryDraft::new(&Reference::new("order", 1), "sale", accounting.today(&ledger)?, "Order 1")?
///     .increase(("1100", 10_000))?
///     .increase(("4000", 10_000))?;
/// accounting.post(&mut tx, &ledger, &sale).await?;
/// tx.commit().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Accounting {
    config: Config,
    clock: Arc<dyn Clock>,
    calendars: HashMap<String, BuildCalendar>,
    pub(super) invariants: Vec<Arc<dyn Invariant>>,
    pub(super) ids: Arc<UlidGenerator>,
}

impl fmt::Debug for Accounting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut calendars: Vec<_> = self.calendars.keys().collect();
        calendars.sort_unstable();
        f.debug_struct("Accounting")
            .field("config", &self.config)
            .field("calendars", &calendars)
            .finish_non_exhaustive()
    }
}

impl Default for Accounting {
    fn default() -> Self {
        Self::new(Config::default())
    }
}

impl Accounting {
    /// With these settings, the system's clock and the two calendars of the crate.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            clock: Arc::new(SystemClock),
            calendars: HashMap::new(),
            invariants: Vec::new(),
            ids: Arc::default(),
        }
        .with_calendar(MonthlyCalendar::NAME, MonthlyCalendar::new)
        .with_calendar(JalaliMonthlyCalendar::NAME, JalaliMonthlyCalendar::new)
    }

    /// Tells the time from `clock`.
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Registers a calendar of your own under `name`, which is what a ledger stores. `build` gets the month the fiscal year
    /// starts in, 1 to 12. The name stays registered for as long as a ledger uses it, always for the same calendar.
    pub fn with_calendar<C: PeriodCalendar + 'static>(
        mut self,
        name: impl Into<String>,
        build: impl Fn(u8) -> Result<C> + Send + Sync + 'static,
    ) -> Self {
        self.calendars.insert(name.into(), Arc::new(move |month| Ok(Box::new(build(month)?))));
        self
    }

    /// Adds a check of your own to those [`verify`](Accounting::verify) runs. The built-in checks always run.
    pub fn with_invariant(mut self, invariant: impl Invariant + 'static) -> Self {
        self.invariants.push(Arc::new(invariant));
        self
    }

    /// The settings.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Changes the settings of this instance; clones made before keep theirs.
    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.config
    }

    pub(super) fn now(&self) -> jiff::Timestamp {
        self.clock.now()
    }

    /// Today in the ledger's own timezone: the default accounting date.
    pub fn today(&self, ledger: &Ledger) -> Result<Date> {
        let zone = TimeZone::get(&ledger.timezone)
            .map_err(|e| Error::Configuration(format!("Timezone {} cannot be read: {e}.", ledger.timezone)))?;
        Ok(self.now().to_zoned_datetime(zone).date())
    }

    /// The key of the ledger's period that contains `date`, e.g. "2026-11".
    pub fn period_key(&self, ledger: &Ledger, date: Date) -> Result<String> {
        self.calendar(ledger)?.key(crate::domain::dates::storable(date)?)
    }

    /// The ledger's period calendar: which period and fiscal year a day is in, and where a period starts and ends.
    pub fn calendar(&self, ledger: &Ledger) -> Result<Box<dyn PeriodCalendar>> {
        self.build_calendar(&ledger.calendar, ledger.fiscal_year_start_month)
    }

    pub(super) fn build_calendar(&self, name: &str, start_month: u8) -> Result<Box<dyn PeriodCalendar>> {
        if !(1..=12).contains(&start_month) {
            return Err(Error::InvalidArgument(format!("A fiscal year starts in month 1 to 12 (got {start_month}).")));
        }
        let build = self.calendars.get(name).ok_or_else(|| {
            Error::InvalidArgument(format!("Calendar {name} is not registered; see Accounting::with_calendar()."))
        })?;
        build(start_month)
    }
}
