//! A database of its own for each test: SQLite in memory, or a schema in the PostgreSQL that DATABASE_URL_TEST names.

use std::io::Write as _;
use std::str::FromStr as _;
use std::sync::Once;

use general_ledger::Conn;
use sqlx::postgres::PgConnectOptions;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{AssertSqlSafe, Connection as _, Executor as _, PgConnection, Postgres, Row as _, Sqlite, SqliteConnection};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sqlite,
    Postgres,
}

/// One connection.
#[derive(Debug)]
pub enum TestDb {
    Sqlite(SqliteConnection),
    Postgres(PgConnection, Box<PgConnectOptions>),
}

/// A transaction of the test, as an application opens one.
pub enum TestTx<'c> {
    Sqlite(sqlx::Transaction<'c, Sqlite>),
    Postgres(sqlx::Transaction<'c, Postgres>),
}

impl<'c> From<&'c mut TestDb> for Conn<'c> {
    fn from(db: &'c mut TestDb) -> Self {
        match db {
            TestDb::Sqlite(c) => Conn::from(c),
            TestDb::Postgres(c, _) => Conn::from(c),
        }
    }
}

impl<'c> From<&'c mut TestTx<'_>> for Conn<'c> {
    fn from(tx: &'c mut TestTx<'_>) -> Self {
        match tx {
            TestTx::Sqlite(tx) => Conn::from(&mut **tx),
            TestTx::Postgres(tx) => Conn::from(&mut **tx),
        }
    }
}

/// Raw SQL, as a script or an older release would send it. Values are written into the text: only for tests.
macro_rules! raw_sql {
    ($c:ident => $executor:expr) => {
        pub async fn try_exec(&mut self, sql: impl Into<String>) -> Result<u64, sqlx::Error> {
            let sql = AssertSqlSafe(sql.into());
            Ok(match self {
                Self::Sqlite($c, ..) => sqlx::raw_sql(sql).execute($executor).await?.rows_affected(),
                Self::Postgres($c, ..) => sqlx::raw_sql(sql).execute($executor).await?.rows_affected(),
            })
        }

        pub async fn exec(&mut self, sql: impl Into<String>) -> u64 {
            let sql = sql.into();
            self.try_exec(sql.clone()).await.unwrap_or_else(|e| panic!("{e}\n{sql}"))
        }

        /// The first column of every row, as text; NULL as "null".
        pub async fn column(&mut self, sql: impl Into<String>) -> Vec<String> {
            let sql = sql.into();
            let wrapped = AssertSqlSafe(sql.clone());
            let rows: Result<Vec<Option<String>>, sqlx::Error> = match self {
                Self::Sqlite($c, ..) => {
                    let rows = sqlx::raw_sql(wrapped).fetch_all($executor).await;
                    rows.and_then(|rows| rows.iter().map(|r| r.try_get_unchecked(0)).collect())
                }
                Self::Postgres($c, ..) => {
                    // The simple protocol sends every value as text.
                    let rows = sqlx::raw_sql(wrapped).fetch_all($executor).await;
                    rows.and_then(|rows| rows.iter().map(|r| r.try_get_unchecked(0)).collect())
                }
            };
            let rows = rows.unwrap_or_else(|e| panic!("{e}\n{sql}"));
            rows.into_iter().map(|v| v.unwrap_or_else(|| "null".into())).collect()
        }

        /// The first column of the first row.
        pub async fn value(&mut self, sql: impl Into<String>) -> String {
            let sql = sql.into();
            self.column(sql.clone()).await.into_iter().next().unwrap_or_else(|| panic!("no row: {sql}"))
        }

        pub async fn int(&mut self, sql: impl Into<String>) -> i64 {
            self.value(sql).await.parse().unwrap()
        }
    };
}

impl TestDb {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Sqlite(_) => Kind::Sqlite,
            Self::Postgres(..) => Kind::Postgres,
        }
    }

    pub async fn begin(&mut self) -> TestTx<'_> {
        match self {
            Self::Sqlite(c) => TestTx::Sqlite(c.begin().await.unwrap()),
            Self::Postgres(c, _) => TestTx::Postgres(c.begin().await.unwrap()),
        }
    }

    /// A second connection to the same PostgreSQL schema: another process.
    pub async fn connect(&self) -> Self {
        match self {
            Self::Sqlite(_) => panic!("a database in memory has one connection"),
            Self::Postgres(_, options) => {
                Self::Postgres(PgConnection::connect_with(options).await.unwrap(), options.clone())
            }
        }
    }
}

impl TestTx<'_> {
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        match self {
            Self::Sqlite(tx) => tx.commit().await,
            Self::Postgres(tx) => tx.commit().await,
        }
    }

    pub async fn rollback(self) {
        match self {
            Self::Sqlite(tx) => tx.rollback().await.unwrap(),
            Self::Postgres(tx) => tx.rollback().await.unwrap(),
        }
    }
}

impl TestDb {
    raw_sql!(c => &mut *c);
}

impl TestTx<'_> {
    raw_sql!(c => &mut **c);
}

fn postgres_url() -> Option<String> {
    static NOTICE: Once = Once::new();
    let url = std::env::var("DATABASE_URL_TEST").ok().filter(|url| !url.is_empty());
    if url.is_none() {
        // Written past the test harness, which hides what a passing test prints.
        NOTICE.call_once(|| {
            let _ = std::io::stderr()
                .write_all(b"\nNOTE: DATABASE_URL_TEST is not set: every `postgres` test passes WITHOUT RUNNING.\n\n");
        });
    }
    url
}

/// Runs `body` on an empty database, and removes the database however the body ends.
pub async fn with_db<F>(kind: Kind, body: impl FnOnce(TestDb) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    match kind {
        Kind::Sqlite => {
            let options = SqliteConnectOptions::from_str("sqlite::memory:").unwrap();
            body(TestDb::Sqlite(SqliteConnection::connect_with(&options).await.unwrap())).await;
        }
        Kind::Postgres => {
            let Some(url) = postgres_url() else { return };
            let options = PgConnectOptions::from_str(&url).unwrap();
            let mut random = [0; 8];
            getrandom::fill(&mut random).unwrap();
            let schema = format!("test_{:016x}", u64::from_be_bytes(random));
            let mut admin = PgConnection::connect_with(&options).await.unwrap();
            admin.execute(AssertSqlSafe(format!("create schema {schema}"))).await.unwrap();

            let options = options.options([("search_path", schema.as_str())]);
            let db = TestDb::Postgres(PgConnection::connect_with(&options).await.unwrap(), Box::new(options));
            // A task of its own, so a failed assertion does not skip the cleanup.
            let outcome = tokio::spawn(body(db)).await;
            admin.execute(AssertSqlSafe(format!("drop schema {schema} cascade"))).await.unwrap();
            if let Err(e) = outcome {
                std::panic::resume_unwind(e.into_panic());
            }
        }
    }
}
