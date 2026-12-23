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

/// A swapped range is refused, not read as an empty report.
pub(crate) fn range(from: Date, to: Date) -> Result<(Date, Date)> {
    let (from, to) = (storable(from)?, storable(to)?);
    if from > to {
        return Err(Error::InvalidArgument(format!("Date range starts after it ends ({from} > {to}).")));
    }
    Ok((from, to))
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
