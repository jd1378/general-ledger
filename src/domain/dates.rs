//! Accounting dates: calendar dates, not instants.

use jiff::civil::Date;

use crate::error::{Error, Result};

/// A real `Y-m-d` day as text: no rollover of 2026-02-30, no year 0, no other form a date parser would take.
pub(crate) fn parse(ymd: &str) -> Result<Date> {
    let bytes = ymd.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() });
    let date = if shaped { ymd.parse::<Date>().ok() } else { None };
    date.filter(|d| d.year() >= 1).ok_or_else(|| Error::InvalidArgument(format!("Expected a Y-m-d date (got {ymd}).")))
}

/// `date` itself, unless its year is before 1: dates are stored and compared as `Y-m-d` text, which has no such year.
pub(crate) fn storable(date: Date) -> Result<Date> {
    if date.year() < 1 {
        return Err(Error::InvalidArgument(format!("Expected a Y-m-d date (got {date}).")));
    }
    Ok(date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn only_a_real_day_is_a_date() {
        assert_eq!(date(2026, 2, 28), parse("2026-02-28").unwrap());
        assert_eq!(date(1, 1, 1), parse("0001-01-01").unwrap());
        assert_eq!(date(9999, 12, 31), parse("9999-12-31").unwrap());
        for refused in [
            "2026-02-30",
            "2026-2-3",
            "0000-01-01",
            "2026-13-01",
            "20260201",
            "2026-02-01T00:00",
            "2026-02-01\n",
            " 2026-02-01",
            "-026-02-01",
            "+026-02-01",
            "2026/02/01",
            "",
            "۲۰۲۶-۰۲",
        ] {
            assert!(matches!(parse(refused), Err(Error::InvalidArgument(_))), "{refused:?}");
        }
        assert!(storable(date(1, 1, 1)).is_ok());
        assert!(matches!(storable(date(0, 12, 31)), Err(Error::InvalidArgument(_))));
    }
}
