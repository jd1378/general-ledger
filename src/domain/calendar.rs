//! Fiscal calendars: which period and fiscal year an accounting date belongs to.

mod jalali;
mod monthly;

use std::fmt::Debug;

use jiff::civil::Date;

use crate::error::{Error, Result};

pub use jalali::JalaliMonthlyCalendar;
pub use monthly::MonthlyCalendar;

/// Maps accounting dates to periods. Implementations must be pure and consistent: `bounds(key(d))` contains `d` for
/// every date `d`, and periods tile time with no gap or overlap.
///
/// A key or fiscal year the calendar does not know is refused with [`Error::InvalidArgument`].
pub trait PeriodCalendar: Debug + Send + Sync {
    /// The key of the period containing `date`, e.g. "2026-12" (at most 16 characters).
    fn key(&self, date: Date) -> Result<String>;

    /// Inclusive start and exclusive end of the period: its first day, and the day after its last one.
    fn bounds(&self, key: &str) -> Result<(Date, Date)>;

    /// The fiscal year the period belongs to, e.g. "2026" (at most 16 characters).
    fn fiscal_year(&self, key: &str) -> Result<String>;

    /// Inclusive start and exclusive end of a fiscal year.
    fn fiscal_year_bounds(&self, fiscal_year: &str) -> Result<(Date, Date)>;
}

fn assert_start_month(month: u8) -> Result<i8> {
    match i8::try_from(month) {
        Ok(m @ 1..=12) => Ok(m),
        _ => Err(Error::InvalidArgument("fiscal_year_start_month must be 1..12".into())),
    }
}

/// "2026-07" as (2026, 7): four digits, a dash and a month 01 to 12.
fn parse_key(key: &str) -> Option<(i16, i8)> {
    let (year, month) = key.split_once('-')?;
    let month: i8 = if month.len() == 2 { digits(month)?.try_into().ok()? } else { return None };
    (1..=12).contains(&month).then_some((parse_year(year)?, month))
}

/// Exactly four digits: a trailing newline or a sign would make a second name for one year.
fn parse_year(year: &str) -> Option<i16> {
    if year.len() == 4 { digits(year) } else { None }
}

fn digits(text: &str) -> Option<i16> {
    if text.bytes().all(|b| b.is_ascii_digit()) { text.parse().ok() } else { None }
}

/// The name of the fiscal year a month belongs to: the year it starts in.
fn fiscal_year_name(year: i16, month: i8, start_month: i8) -> String {
    format!("{:04}", if month >= start_month { year } else { year - 1 })
}

fn period_out_of_range(key: &str) -> Error {
    Error::InvalidArgument(format!("Period {key} is not within the years 0001 to 9999."))
}

fn year_out_of_range(fiscal_year: &str) -> Error {
    Error::InvalidArgument(format!("Fiscal year {fiscal_year} is not within the years 0001 to 9999."))
}
