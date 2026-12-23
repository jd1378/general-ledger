//! Settings.

/// The settings of an [`Accounting`](crate::Accounting). Change what you need:
///
/// ```
/// use general_ledger::Config;
///
/// let config = Config { max_future_days: Some(7), ..Config::default() };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The calendar of a new ledger, by the name it is registered under: [`MonthlyCalendar::NAME`]
    /// (Gregorian months, the default), [`JalaliMonthlyCalendar::NAME`] (Persian months) or one of your own. Each ledger
    /// stores its own copy, so a change touches no existing ledger; the same goes for the next two settings.
    ///
    /// [`MonthlyCalendar::NAME`]: crate::MonthlyCalendar::NAME
    /// [`JalaliMonthlyCalendar::NAME`]: crate::JalaliMonthlyCalendar::NAME
    pub calendar: String,
    /// The month the fiscal year of a new ledger starts in: 1 = January (or Farvardin).
    pub fiscal_year_start_month: u8,
    /// The code of the exchange account a new ledger uses (`None`: its entries cannot mix currencies until one is set).
    /// It must be a postable revenue or expense account that takes every currency, needs no party, may go negative, is
    /// not revaluable and not archived. Exchanges, conversion rounding, realized exchange results and revaluations go
    /// through it; nothing writes to it directly.
    pub exchange_account: Option<String>,
    /// Cap on each line's base amount, in minor units: an overflow and sanity guard. It does not catch a typo below it, so
    /// set it to the largest line your business can really post. It does not apply to a revaluation.
    pub max_line_amount: Option<i64>,
    /// How far past today (in the ledger's timezone) an entry may be dated. Future-dated entries are a common fraud and
    /// fat-finger vector; keep this small.
    pub max_future_days: Option<u32>,
    /// Soft-close a period only when every earlier one is soft- or hard-closed, and hard-close it only when every earlier
    /// one is hard-closed.
    pub sequential_close: bool,
    /// Allow closing a period (and a fiscal year) before its last day has passed.
    pub allow_early_close: bool,
    /// Give every entry a gapless number per ledger and fiscal year (SERIES-FY-000001). Off by default because of its
    /// cost: all postings of one ledger-year then wait for each other on one counter row until they commit. Turn it on,
    /// before the first posting, where the law or your auditor asks for numbered journal entries.
    ///
    /// A fiscal year keeps the numbering of its first posting: a change here applies from the next fiscal year with no
    /// posting.
    pub numbering_enabled: bool,
    /// The series of entry numbers. No `-`, and at most 16 characters with a four-digit fiscal year.
    pub numbering_series: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            calendar: crate::MonthlyCalendar::NAME.into(),
            fiscal_year_start_month: 1,
            exchange_account: None,
            max_line_amount: Some(100_000_000_000_000),
            max_future_days: Some(31),
            sequential_close: true,
            allow_early_close: false,
            numbering_enabled: false,
            numbering_series: "JE".into(),
        }
    }
}
