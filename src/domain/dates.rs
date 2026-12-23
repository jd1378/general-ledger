//! Accounting dates: calendar dates, not instants.

use jiff::civil::Date;

use crate::error::{Error, Result};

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
    fn a_date_before_year_1_is_refused() {
        assert!(storable(date(1, 1, 1)).is_ok());
        assert!(matches!(storable(date(0, 12, 31)), Err(Error::InvalidArgument(_))));
    }
}
