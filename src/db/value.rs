//! Typed parameters and columns. Dates, times and ids need care on both databases: PostgreSQL compares by declared type
//! (an id bound as `text` would not use the index of a `char(26)` column), SQLite stores dates and times as text.

use jiff::civil::{Date, DateTime};
use jiff::{Timestamp, tz::TimeZone};
use sqlx::Row as _;
use sqlx::error::BoxDynError;

use crate::domain::ints;
use crate::error::{Error, Result};

/// A bound parameter.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Val<'a> {
    /// A `char(26)` id.
    Id(&'a str),
    OptId(Option<&'a str>),
    /// A list of ids, for [`Conn::any`](super::Conn::any).
    Ids(&'a [String]),
    Text(&'a str),
    OptText(Option<&'a str>),
    /// A list of texts, for [`Conn::any`](super::Conn::any).
    Texts(&'a [String]),
    Int(i64),
    Bool(bool),
    OptBool(Option<bool>),
    Date(Date),
    /// A recorded time, stored as UTC wall time with microseconds.
    Time(Timestamp),
    OptTime(Option<Timestamp>),
    /// `created_at` and `updated_at` of ledgers and accounts: whole seconds.
    Seconds(Timestamp),
    /// JSON text.
    Json(Option<&'a str>),
}

/// A row of a result.
#[derive(Debug)]
pub(crate) enum Row {
    #[cfg(feature = "postgres")]
    Postgres(sqlx::postgres::PgRow),
    #[cfg(feature = "sqlite")]
    Sqlite(sqlx::sqlite::SqliteRow),
}

/// The column as `Option<$pg>` or `Option<$sqlite>`, unchecked: an expression has no declared type on SQLite, and
/// PostgreSQL's integers come in three widths that one `i64` reads.
macro_rules! get {
    ($row:expr, $column:expr, $pg:ty, $sqlite:ty) => {
        match $row {
            #[cfg(feature = "postgres")]
            Row::Postgres(r) => r.try_get_unchecked::<Option<$pg>, _>($column)?.map(Into::into),
            #[cfg(feature = "sqlite")]
            Row::Sqlite(r) => r.try_get_unchecked::<Option<$sqlite>, _>($column)?.map(Into::into),
        }
    };
}

fn missing(column: &str) -> Error {
    Error::Database(sqlx::Error::ColumnDecode {
        index: column.into(),
        source: Box::new(sqlx::error::UnexpectedNullError),
    })
}

impl Row {
    pub(crate) fn opt_text(&self, column: &str) -> Result<Option<String>> {
        Ok(get!(self, column, String, String))
    }

    pub(crate) fn text(&self, column: &str) -> Result<String> {
        self.opt_text(column)?.ok_or_else(|| missing(column))
    }

    pub(crate) fn opt_int(&self, column: &str) -> Result<Option<i64>> {
        Ok(get!(self, column, i64, i64))
    }

    pub(crate) fn int(&self, column: &str) -> Result<i64> {
        self.opt_int(column)?.ok_or_else(|| missing(column))
    }

    pub(crate) fn opt_bool(&self, column: &str) -> Result<Option<bool>> {
        Ok(get!(self, column, bool, bool))
    }

    pub(crate) fn bool(&self, column: &str) -> Result<bool> {
        self.opt_bool(column)?.ok_or_else(|| missing(column))
    }

    pub(crate) fn opt_date(&self, column: &str) -> Result<Option<Date>> {
        let day: Option<Day> = get!(self, column, Day, Day);
        Ok(day.map(|d| d.0))
    }

    pub(crate) fn date(&self, column: &str) -> Result<Date> {
        self.opt_date(column)?.ok_or_else(|| missing(column))
    }

    pub(crate) fn opt_time(&self, column: &str) -> Result<Option<Timestamp>> {
        let time: Option<Time> = get!(self, column, Time, Time);
        Ok(time.map(|t| t.0))
    }

    pub(crate) fn time(&self, column: &str) -> Result<Timestamp> {
        self.opt_time(column)?.ok_or_else(|| missing(column))
    }

    /// A sum selected as `cast(sum(...) as text)`: PostgreSQL's `sum(bigint)` is a numeric, which may not fit. A sum of
    /// no rows is 0.
    pub(crate) fn sum(&self, column: &str) -> Result<i64> {
        self.opt_text(column)?.map_or(Ok(0), |text| ints::from_db(&text))
    }
}

/// A calendar date column.
struct Day(Date);

/// A column of UTC wall time.
struct Time(Timestamp);

fn parse_time(text: &str) -> Result<Time, BoxDynError> {
    Ok(Time(TimeZone::UTC.to_timestamp(text.parse::<DateTime>()?)?))
}

fn parse_day(text: &str) -> Result<Day, BoxDynError> {
    // A date column may carry a midnight time when another writer formatted it.
    Ok(Day(text.get(..10).unwrap_or(text).parse()?))
}

#[cfg(feature = "postgres")]
pub(super) use pg::postgres;

#[cfg(feature = "postgres")]
mod pg {
    use sqlx::encode::IsNull;
    use sqlx::postgres::types::Oid;
    use sqlx::postgres::{PgArgumentBuffer, PgArguments, PgHasArrayType, PgTypeInfo, PgValueFormat, PgValueRef};
    use sqlx::{Arguments as _, Decode, Encode, Postgres, Type};

    use super::*;

    const EPOCH: Date = jiff::civil::date(2000, 1, 1);
    /// Microseconds from the Unix epoch to PostgreSQL's.
    const EPOCH_MICROS: i64 = 946_684_800_000_000;

    /// `$ty` is sent as the built-in type of this oid, in its binary form.
    macro_rules! typed {
        ($ty:ty, $oid:literal) => {
            impl Type<Postgres> for $ty {
                fn type_info() -> PgTypeInfo {
                    PgTypeInfo::with_oid(Oid($oid))
                }
            }
        };
    }

    struct Id<'a>(&'a str);
    typed!(Id<'_>, 1042);

    impl PgHasArrayType for Id<'_> {
        fn array_type_info() -> PgTypeInfo {
            PgTypeInfo::with_oid(Oid(1014))
        }
    }

    impl Encode<'_, Postgres> for Id<'_> {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            buf.extend_from_slice(self.0.as_bytes());
            Ok(IsNull::No)
        }
    }

    struct Json<'a>(&'a str);
    typed!(Json<'_>, 114);

    impl Encode<'_, Postgres> for Json<'_> {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            buf.extend_from_slice(self.0.as_bytes());
            Ok(IsNull::No)
        }
    }

    typed!(Day, 1082);

    impl Encode<'_, Postgres> for Day {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            let days: i32 = (self.0 - EPOCH).get_days();
            buf.extend_from_slice(&days.to_be_bytes());
            Ok(IsNull::No)
        }
    }

    impl Decode<'_, Postgres> for Day {
        fn decode(value: PgValueRef<'_>) -> Result<Self, BoxDynError> {
            if value.format() == PgValueFormat::Text {
                return parse_day(value.as_str()?);
            }
            let days = i32::from_be_bytes(value.as_bytes()?.try_into()?);
            Ok(Self(EPOCH.checked_add(jiff::Span::new().try_days(days)?)?))
        }
    }

    typed!(Time, 1114);

    impl Encode<'_, Postgres> for Time {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            let micros = self.0.as_microsecond().checked_sub(EPOCH_MICROS).ok_or("time out of range")?;
            buf.extend_from_slice(&micros.to_be_bytes());
            Ok(IsNull::No)
        }
    }

    impl Decode<'_, Postgres> for Time {
        fn decode(value: PgValueRef<'_>) -> Result<Self, BoxDynError> {
            if value.format() == PgValueFormat::Text {
                return parse_time(value.as_str()?);
            }
            let micros = i64::from_be_bytes(value.as_bytes()?.try_into()?);
            Ok(Self(Timestamp::from_microsecond(micros.checked_add(EPOCH_MICROS).ok_or("time out of range")?)?))
        }
    }

    pub(in crate::db) fn postgres(values: &[Val<'_>]) -> Result<PgArguments> {
        let mut args = PgArguments::default();
        for value in values {
            refuse_nul(value)?;
            match *value {
                Val::Id(v) => args.add(Id(v)),
                Val::OptId(v) => args.add(v.map(Id)),
                Val::Ids(v) => args.add(v.iter().map(|id| Id(id)).collect::<Vec<_>>()),
                Val::Text(v) => args.add(v),
                Val::OptText(v) => args.add(v),
                Val::Texts(v) => args.add(v),
                Val::Int(v) => args.add(v),
                Val::Bool(v) => args.add(v),
                Val::OptBool(v) => args.add(v),
                Val::Date(v) => args.add(Day(v)),
                Val::Time(v) => args.add(Time(v)),
                Val::OptTime(v) => args.add(v.map(Time)),
                Val::Seconds(v) => args.add(Time(whole_seconds(v)?)),
                Val::Json(v) => args.add(v.map(Json)),
            }
            .map_err(sqlx::Error::Encode)?;
        }
        Ok(args)
    }
}

/// The server cannot store it and would fail the caller's whole transaction.
#[cfg(feature = "postgres")]
fn refuse_nul(value: &Val<'_>) -> Result<()> {
    let has_nul = match *value {
        Val::Id(v) | Val::Text(v) => v.contains('\0'),
        Val::OptId(v) | Val::OptText(v) => v.is_some_and(|v| v.contains('\0')),
        Val::Ids(v) | Val::Texts(v) => v.iter().any(|v| v.contains('\0')),
        _ => false,
    };
    if has_nul { Err(Error::InvalidArgument("A text contains a NUL byte.".into())) } else { Ok(()) }
}

/// Cut, not rounded: a time in the future would look like a later write.
#[cfg(feature = "postgres")]
fn whole_seconds(time: Timestamp) -> Result<Timestamp> {
    Timestamp::from_second(time.as_second()).map_err(|e| Error::Database(sqlx::Error::Encode(e.into())))
}

#[cfg(feature = "sqlite")]
pub(super) use lite::sqlite;

#[cfg(feature = "sqlite")]
mod lite {
    use sqlx::sqlite::{SqliteArguments, SqliteTypeInfo, SqliteValueRef};
    use sqlx::{Arguments as _, Decode, Sqlite, Type};

    use super::*;

    impl Type<Sqlite> for Day {
        fn type_info() -> SqliteTypeInfo {
            <str as Type<Sqlite>>::type_info()
        }
    }

    impl Decode<'_, Sqlite> for Day {
        fn decode(value: SqliteValueRef<'_>) -> Result<Self, BoxDynError> {
            parse_day(<&str as Decode<Sqlite>>::decode(value)?)
        }
    }

    impl Type<Sqlite> for Time {
        fn type_info() -> SqliteTypeInfo {
            <str as Type<Sqlite>>::type_info()
        }
    }

    impl Decode<'_, Sqlite> for Time {
        fn decode(value: SqliteValueRef<'_>) -> Result<Self, BoxDynError> {
            parse_time(<&str as Decode<Sqlite>>::decode(value)?)
        }
    }

    fn time(time: Timestamp) -> String {
        time.strftime("%Y-%m-%d %H:%M:%S%.6f").to_string()
    }

    pub(in crate::db) fn sqlite(values: &[Val<'_>]) -> Result<SqliteArguments> {
        let mut args = SqliteArguments::default();
        for value in values {
            match *value {
                Val::Id(v) | Val::Text(v) => args.add(v),
                Val::OptId(v) | Val::OptText(v) | Val::Json(v) => args.add(v),
                Val::Ids(v) | Val::Texts(v) => args.add(serde_json::Value::from(v).to_string()),
                Val::Int(v) => args.add(v),
                Val::Bool(v) => args.add(v),
                Val::OptBool(v) => args.add(v),
                Val::Date(v) => args.add(v.to_string()),
                Val::Time(v) => args.add(time(v)),
                Val::OptTime(v) => args.add(v.map(time)),
                Val::Seconds(v) => args.add(v.strftime("%Y-%m-%d %H:%M:%S").to_string()),
            }
            .map_err(sqlx::Error::Encode)?;
        }
        Ok(args)
    }
}
