//! Port of tests/Unit/CalendarTest.php.

use general_ledger::{Error, JalaliMonthlyCalendar, MonthlyCalendar, PeriodCalendar};
use jiff::civil::{Date, date};
use jiff::{Span, ToSpan};

/// The length of every Persian year as ICU 76 (PHP 8.4) has it, from year 1 on: one bit per year, 1 for a leap year,
/// four years per hexadecimal digit. Made from the month starts JalaliMonthlyCalendar::bounds() gives in PHP, which
/// were checked to be six months of 31 days, five of 30 and the rest, and equal to what its key() gives for every day
/// from 0622-03-21 to 9999-12-31.
const ICU_LEAP_YEARS: &str = include_str!("data/persian_leap_years.txt");

fn monthly(start: u8) -> MonthlyCalendar {
    MonthlyCalendar::new(start).unwrap()
}

fn jalali(start: u8) -> JalaliMonthlyCalendar {
    JalaliMonthlyCalendar::new(start).unwrap()
}

fn days(from: Date, count: i64) -> Date {
    from.checked_add(Span::new().days(count)).unwrap()
}

#[test]
fn monthly_keys_and_bounds() {
    let cal = monthly(1);

    assert_eq!("2026-02", cal.key(date(2026, 2, 28)).unwrap());
    assert_eq!((date(2026, 12, 1), date(2027, 1, 1)), cal.bounds("2026-12").unwrap());
    assert_eq!("2026", cal.fiscal_year("2026-12").unwrap());
}

#[test]
fn fiscal_year_starting_in_july() {
    let cal = monthly(7);

    assert_eq!("2025", cal.fiscal_year("2026-06").unwrap());
    assert_eq!("2026", cal.fiscal_year("2026-07").unwrap());
}

#[test]
fn jalali_new_year() {
    let cal = jalali(1);

    assert_eq!("1404-12", cal.key(date(2026, 3, 20)).unwrap());
    assert_eq!("1405-01", cal.key(date(2026, 3, 21)).unwrap());
    assert_eq!((date(2026, 3, 21), date(2026, 4, 21)), cal.bounds("1405-01").unwrap());
    assert_eq!("1405", cal.fiscal_year("1405-01").unwrap());
}

/// Against Borkowski's algorithm (the one jalaali-js uses, matching the official astronomical calendar): every Nowruz
/// and month start from 1300 to 1500.
#[test]
fn jalali_matches_the_reference_calendar() {
    let cal = jalali(1);
    for year in 1300..=1500 {
        let mut day = nowruz(year);
        assert_eq!((day, nowruz(year + 1)), cal.fiscal_year_bounds(&year.to_string()).unwrap(), "year {year}");
        for month in 1..=12 {
            let key = format!("{year:04}-{month:02}");
            assert_eq!(day, cal.bounds(&key).unwrap().0, "{key}");
            assert_eq!(key, cal.key(day).unwrap(), "{day}");
            day = days(day, if month <= 6 { 31 } else { 30 });
        }
    }
}

/// 1 Farvardin of a year in the Gregorian calendar, by Borkowski's breaks table (valid -61..3177).
fn nowruz(jy: i64) -> Date {
    let breaks =
        [-61, 9, 38, 199, 426, 686, 756, 818, 1111, 1181, 1210, 1635, 2060, 2097, 2192, 2262, 2324, 2394, 2456, 3178];
    let gy = jy + 621;
    let mut leap_j = -14;
    let mut jp = breaks[0];
    let mut jump = 0;
    for jm in &breaks[1..] {
        jump = jm - jp;
        if jy < *jm {
            break;
        }
        leap_j += jump / 33 * 8 + jump % 33 / 4;
        jp = *jm;
    }
    let n = jy - jp;
    leap_j += n / 33 * 8 + (n % 33 + 3) / 4;
    if jump % 33 == 4 && jump - n == 4 {
        leap_j += 1;
    }
    let leap_g = gy / 4 - (gy / 100 + 1) * 3 / 4 - 150;

    days(date(gy as i16, 3, 1), 19 + leap_j - leap_g)
}

/// Not in PHP, where ICU is the implementation: every month start and every day this calendar takes is as ICU has it.
#[test]
fn jalali_is_icus_calendar_on_every_day() {
    let cal = jalali(1);
    let mut day = date(622, 3, 21);
    assert!(matches!(cal.key(day.yesterday().unwrap()), Err(Error::InvalidArgument(_))));

    let leap_years = ICU_LEAP_YEARS
        .chars()
        .filter_map(|c| c.to_digit(16))
        .flat_map(|digit| [8, 4, 2, 1].map(|bit| digit & bit != 0));
    for (year, leap) in (1..).zip(leap_years) {
        for month in 1..=12 {
            let key = format!("{year:04}-{month:02}");
            let length = match month {
                1..=6 => 31,
                7..=11 => 30,
                _ => 29 + i64::from(leap),
            };
            let end = day.checked_add(length.days());
            match &end {
                Ok(end) => assert_eq!((day, *end), cal.bounds(&key).unwrap(), "{key}"),
                Err(_) => assert!(matches!(cal.bounds(&key), Err(Error::InvalidArgument(_))), "{key}"),
            }
            for _ in 0..length {
                assert_eq!(key, cal.key(day).unwrap(), "{day}");
                match day.tomorrow() {
                    Ok(next) => day = next,
                    Err(_) => {
                        assert_eq!((date(9999, 12, 31), "9378-10"), (day, key.as_str()));
                        return;
                    }
                }
            }
        }
    }
    panic!("the reference ends on {day}");
}

#[test]
fn jalali_fiscal_year_starting_in_mehr() {
    let cal = jalali(7);

    assert_eq!("1404", cal.fiscal_year("1405-06").unwrap());
    assert_eq!("1405", cal.fiscal_year("1405-07").unwrap());
    assert_eq!((date(2026, 9, 23), date(2027, 9, 23)), cal.fiscal_year_bounds("1405").unwrap());
}

/// Every day falls inside the bounds of its own period, and periods tile.
#[test]
fn periods_tile_time() {
    for cal in [&monthly(4) as &dyn PeriodCalendar, &jalali(1)] {
        let mut previous: Option<(String, Date)> = None;
        for i in 0..1200 {
            let day = days(date(2024, 1, 1), i);
            let key = cal.key(day).unwrap();
            let (start, end) = cal.bounds(&key).unwrap();
            assert!(start <= day && day < end, "{day} outside {key}");
            match &previous {
                Some((k, _)) if *k == key => {}
                other => {
                    if let Some((_, previous_end)) = other {
                        assert_eq!(*previous_end, start, "gap before {key}");
                    }
                    previous = Some((key, end));
                }
            }
        }
    }
}

#[test]
fn fiscal_year_bounds_contain_their_periods() {
    for cal in [&monthly(1) as &dyn PeriodCalendar, &monthly(7), &jalali(1), &jalali(7), &jalali(12)] {
        for i in (0..1200).step_by(9) {
            let day = days(date(2026, 1, 1), i);
            let year = cal.fiscal_year(&cal.key(day).unwrap()).unwrap();
            let (start, end) = cal.fiscal_year_bounds(&year).unwrap();
            assert!(start <= day && day < end, "{cal:?} {day}");
        }
    }
    assert_eq!((date(2026, 7, 1), date(2027, 7, 1)), monthly(7).fiscal_year_bounds("2026").unwrap());
    assert_eq!((date(2026, 3, 21), date(2027, 3, 21)), jalali(1).fiscal_year_bounds("1405").unwrap());
}

#[test]
fn a_fiscal_year_name_round_trips_below_year_1000() {
    let cal = monthly(1);

    assert_eq!("0999", cal.fiscal_year("0999-03").unwrap());
    assert_eq!(date(999, 1, 1), cal.fiscal_year_bounds("0999").unwrap().0);
}

#[test]
fn malformed_keys_and_years_are_refused() {
    let refused = |what: &str, error: Option<Error>| {
        assert!(matches!(error, Some(Error::InvalidArgument(_))), "{what} gave {error:?}")
    };

    refused("month 13", monthly(1).bounds("2026-13").err());
    refused("a short year", monthly(1).fiscal_year_bounds("26").err());
    refused("start month 13", MonthlyCalendar::new(13).err());
    refused("Jalali start month 0", JalaliMonthlyCalendar::new(0).err());
    refused("Jalali start month 13", JalaliMonthlyCalendar::new(13).err());
    // A trailing newline would make a second idempotency key for one year-end close.
    refused("a year and a newline", monthly(1).fiscal_year_bounds("2026\n").err());
    refused("a key and a newline", monthly(1).bounds("2026-07\n").err());
    refused("a Jalali year and a newline", jalali(1).fiscal_year_bounds("1405\n").err());
    refused("a Jalali key and a newline", jalali(1).bounds("1405-07\n").err());

    // Rust only: the date type ends with the year 9999.
    refused("a month past the year 9999", monthly(1).bounds("9999-12").err());
    refused("a year past the year 9999", jalali(1).fiscal_year_bounds("9999").err());
}

/// Not in the PHP tests, and not the PHP package's text: that one names the day after.
#[test]
fn the_persian_calendar_starts_on_the_day_its_refusal_names() {
    let calendar = JalaliMonthlyCalendar::new(1).unwrap();
    assert_eq!("0001-01", calendar.key(date(622, 3, 21)).unwrap());
    let refused = calendar.key(date(622, 3, 20)).unwrap_err().to_string();
    assert_eq!("The Persian calendar starts on 0622-03-21 (got 0622-03-20).", refused);
}
