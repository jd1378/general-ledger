use jiff::civil::Date;

use super::{
    PeriodCalendar, assert_start_month, fiscal_year_name, parse_key, parse_year, period_out_of_range, year_out_of_range,
};
use crate::error::{Error, Result};

/// Gregorian calendar months, with keys like "2026-07". The fiscal year is named after the calendar year it starts
/// in: with a July start, 2026-07 to 2027-06 is fiscal year "2026".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthlyCalendar {
    start_month: i8,
}

impl MonthlyCalendar {
    /// The name a ledger stores for this calendar: the class of the PHP package, so that both read each other's books.
    pub const NAME: &str = r"Jd1378\Accounting\Periods\MonthlyCalendar";

    /// A calendar whose fiscal year starts in `fiscal_year_start_month` (1 to 12).
    pub fn new(fiscal_year_start_month: u8) -> Result<Self> {
        Ok(Self { start_month: assert_start_month(fiscal_year_start_month)? })
    }

    fn parse(key: &str) -> Result<(i16, i8)> {
        parse_key(key).ok_or_else(|| Error::InvalidArgument(format!("Not a monthly period key: {key}")))
    }
}

impl PeriodCalendar for MonthlyCalendar {
    fn key(&self, date: Date) -> Result<String> {
        Ok(format!("{:04}-{:02}", date.year(), date.month()))
    }

    fn bounds(&self, key: &str) -> Result<(Date, Date)> {
        let (year, month) = Self::parse(key)?;
        let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
        Date::new(year, month, 1)
            .and_then(|start| Ok((start, Date::new(next_year, next_month, 1)?)))
            .map_err(|_| period_out_of_range(key))
    }

    fn fiscal_year(&self, key: &str) -> Result<String> {
        let (year, month) = Self::parse(key)?;
        Ok(fiscal_year_name(year, month, self.start_month))
    }

    fn fiscal_year_bounds(&self, fiscal_year: &str) -> Result<(Date, Date)> {
        let year = parse_year(fiscal_year)
            .ok_or_else(|| Error::InvalidArgument(format!("Not a fiscal year: {fiscal_year}")))?;
        Date::new(year, self.start_month, 1)
            .and_then(|start| Ok((start, Date::new(year + 1, self.start_month, 1)?)))
            .map_err(|_| year_out_of_range(fiscal_year))
    }
}
