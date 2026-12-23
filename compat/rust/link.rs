//! A connection the tools use next to the crate's own calls: raw SQL, rows of any shape.

use std::str::FromStr as _;

use general_ledger::Conn;
use serde_json::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{
    AssertSqlSafe, Column as _, Connection as _, PgConnection, Row as _, SqliteConnection, TypeInfo as _, ValueRef as _,
};

use crate::Failure;

/// An open database.
pub enum Database {
    Sqlite(SqliteConnection),
    Postgres(PgConnection),
}

/// The connection of a database, or of a transaction on it.
pub enum Link<'c> {
    Sqlite(&'c mut SqliteConnection),
    Postgres(&'c mut PgConnection),
}

impl Database {
    /// `sqlite` (in memory), the path of an SQLite file, or a PostgreSQL URL.
    pub async fn open(name: &str) -> Result<Self, Failure> {
        if name.starts_with("postgres:") || name.starts_with("pgsql:") {
            let options = PgConnectOptions::from_str(&name.replacen("pgsql:", "postgres:", 1))?;
            return Ok(Self::Postgres(PgConnection::connect_with(&options).await?));
        }
        let options = if name == "sqlite" {
            SqliteConnectOptions::from_str("sqlite::memory:")?
        } else {
            SqliteConnectOptions::new().filename(name).create_if_missing(true)
        };
        Ok(Self::Sqlite(SqliteConnection::connect_with(&options).await?))
    }

    pub fn link(&mut self) -> Link<'_> {
        match self {
            Self::Sqlite(c) => Link::Sqlite(c),
            Self::Postgres(c) => Link::Postgres(c),
        }
    }
}

impl Link<'_> {
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    /// For a call of the crate.
    pub fn conn(&mut self) -> Conn<'_> {
        match self {
            Self::Sqlite(c) => Conn::from(&mut **c),
            Self::Postgres(c) => Conn::from(&mut **c),
        }
    }

    pub async fn execute(&mut self, sql: impl Into<String>) -> Result<u64, sqlx::Error> {
        let sql = AssertSqlSafe(sql.into());
        Ok(match self {
            Self::Sqlite(c) => sqlx::raw_sql(sql).execute(&mut **c).await?.rows_affected(),
            Self::Postgres(c) => sqlx::raw_sql(sql).execute(&mut **c).await?.rows_affected(),
        })
    }

    /// Every row as PHP's PDO returns it: integers and booleans as such, everything else as text.
    pub async fn rows(&mut self, sql: impl Into<String>) -> Result<Vec<Vec<Value>>, sqlx::Error> {
        let sql = AssertSqlSafe(sql.into());
        match self {
            Self::Sqlite(c) => {
                let rows = sqlx::raw_sql(sql).fetch_all(&mut **c).await?;
                rows.iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|i| {
                                let value = row.try_get_raw(i)?;
                                Ok(match value.type_info().name() {
                                    _ if value.is_null() => Value::Null,
                                    "INTEGER" => row.try_get_unchecked::<i64, _>(i)?.into(),
                                    "REAL" => row.try_get_unchecked::<f64, _>(i)?.into(),
                                    _ => row.try_get_unchecked::<String, _>(i)?.into(),
                                })
                            })
                            .collect()
                    })
                    .collect()
            }
            // The simple protocol sends every value as text.
            Self::Postgres(c) => {
                let rows = sqlx::raw_sql(sql).fetch_all(&mut **c).await?;
                rows.iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|i| {
                                let Some(text) = row.try_get_unchecked::<Option<String>, _>(i)? else {
                                    return Ok(Value::Null);
                                };
                                Ok(match row.column(i).type_info().name() {
                                    "INT2" | "INT4" | "INT8" => {
                                        text.parse::<i64>().map_or_else(|_| text.into(), Value::from)
                                    }
                                    "BOOL" => (text == "t").into(),
                                    _ => text.into(),
                                })
                            })
                            .collect()
                    })
                    .collect()
            }
        }
    }

    /// The first column of the first row, when that is text.
    pub async fn text(&mut self, sql: impl Into<String>) -> Result<Option<String>, sqlx::Error> {
        Ok(self.rows(sql).await?.first().and_then(|row| row[0].as_str().map(Into::into)))
    }
}

/// `value` as an SQL literal.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
