use jiff::Span;
use jiff::civil::Date;

use super::{
    PeriodCalendar, assert_start_month, fiscal_year_name, parse_key, parse_year, period_out_of_range, year_out_of_range,
};
use crate::error::{Error, Result};

/// 1 Farvardin of year 1, as ICU dates it in the proleptic Gregorian calendar.
const FIRST_DAY: Date = jiff::civil::date(622, 3, 21);

/// Days of the first six months, of 31 days each; the next five have 30, the last the rest of its year.
const FIRST_HALF: i64 = 6 * 31;

/// Persian (Solar Hijri) months, with keys like "1405-09". Bounds are Gregorian dates, so the database never needs to
/// know the Persian calendar. The fiscal year is named after the Persian year it starts in: with a start month of 7
/// (Mehr), 1405-07 to 1406-06 is fiscal year "1405".
///
/// Leap years follow the 33-year cycle of ICU up to release 76, which is the official (astronomical) calendar for the
/// years 1300 to 1500 at least. ICU 77 and later move the leap day of some years from 1502 (2123) on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JalaliMonthlyCalendar {
    start_month: i8,
}

impl JalaliMonthlyCalendar {
    /// The name a ledger stores for this calendar: the class of the PHP package, so that both read each other's books.
    pub const NAME: &str = r"Jd1378\Accounting\Periods\JalaliMonthlyCalendar";

    /// A calendar whose fiscal year starts in `fiscal_year_start_month` (1 = Farvardin, 12 = Esfand).
    pub fn new(fiscal_year_start_month: u8) -> Result<Self> {
        Ok(Self { start_month: assert_start_month(fiscal_year_start_month)? })
    }

    fn parse(key: &str) -> Result<(i16, i8)> {
        parse_key(key).ok_or_else(|| Error::InvalidArgument(format!("Not a Jalali period key: {key}")))
    }
}

impl PeriodCalendar for JalaliMonthlyCalendar {
    fn key(&self, date: Date) -> Result<String> {
        let day = date.duration_since(FIRST_DAY).as_hours() / 24;
        if day < 0 {
            // The PHP package's text, which is one day off: 0622-03-21 is the first day it takes.
            return Err(Error::InvalidArgument(format!("The Persian calendar starts on 0622-03-22 (got {date}).")));
        }
        let year = 1 + (33 * day + 3) / 12_053;
        let of_year = day - year_start(year);
        let month = if of_year < FIRST_HALF { of_year / 31 } else { 6 + (of_year - FIRST_HALF) / 30 };
        Ok(format!("{year:04}-{:02}", month + 1))
    }

    fn bounds(&self, key: &str) -> Result<(Date, Date)> {
        let (year, month) = Self::parse(key)?;
        let next = if month == 12 { gregorian(year + 1, 1) } else { gregorian(year, month + 1) };
        gregorian(year, month).zip(next).ok_or_else(|| period_out_of_range(key))
    }

    fn fiscal_year(&self, key: &str) -> Result<String> {
        let (year, month) = Self::parse(key)?;
        Ok(fiscal_year_name(year, month, self.start_month))
    }

    fn fiscal_year_bounds(&self, fiscal_year: &str) -> Result<(Date, Date)> {
        let year = parse_year(fiscal_year)
            .ok_or_else(|| Error::InvalidArgument(format!("Not a fiscal year: {fiscal_year}")))?;
        gregorian(year, self.start_month)
            .zip(gregorian(year + 1, self.start_month))
            .ok_or_else(|| year_out_of_range(fiscal_year))
    }
}

/// Days from the calendar's first day to the first of `year`: eight leap years in 33.
fn year_start(year: i64) -> i64 {
    365 * (year - 1) + (8 * year + 21).div_euclid(33)
}

/// The first day of a Persian month, or `None` past the year 9999.
fn gregorian(year: i16, month: i8) -> Option<Date> {
    let before = i64::from(month - 1);
    let day = year_start(i64::from(year)) + if before <= 6 { 31 * before } else { FIRST_HALF + 30 * (before - 6) };
    FIRST_DAY.checked_add(Span::new().try_days(day).ok()?).ok()
}
