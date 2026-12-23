//! The only place with SQL. Everything above it speaks in domain types.
//!
//! Statements are written once for both databases, with `$1` placeholders. What differs is behind the small methods of
//! [`Conn`] (`for_share()`, `any()`, ...) and the typed parameters of [`Val`].

pub(crate) mod accounts;
pub(crate) mod balances;
pub(crate) mod checks;
pub(crate) mod currencies;
pub(crate) mod entries;
pub(crate) mod ledgers;
pub(crate) mod period_end;
pub(crate) mod periods;
pub(crate) mod reports;
pub(crate) mod schema;
pub(crate) mod sequences;
mod value;

use std::borrow::Cow;
use std::future::poll_fn;

use sqlx::{AssertSqlSafe, Connection as _, SqlSafeStr as _};
#[cfg(feature = "postgres")]
use sqlx::{PgConnection, Postgres};
#[cfg(feature = "sqlite")]
use sqlx::{Sqlite, SqliteConnection};

use crate::domain::json;
use crate::domain::reference::Reference;
use crate::error::{Error, Result};
pub(crate) use value::{Row, Val};

/// A connection to the accounting database, borrowed for one call.
///
/// Every function takes `impl Into<Conn<'_>>`: give it `&mut *tx` of the transaction that saves your document, or
/// `&mut conn` when the call stands on its own. A call that writes opens its own transaction, or a savepoint inside
/// yours, so it either happens as a whole or not at all, and yours goes on after a refusal.
///
/// Open your transactions with sqlx (`begin()`), not with a `BEGIN` of your own: sqlx has to know about them, or the
/// call would commit your transaction instead of using a savepoint.
///
/// **Roll your transaction back when you stop waiting for a call** (a timeout, `select!`), as you would after an error of
/// the connection. A call that is dropped at the wrong moment ends your transaction without an error (seen with sqlx
/// 0.9.1): what you did before it is gone, and what you do after it is saved at once, whatever `commit()` answers. The
/// `rollback()` may itself fail with "savepoint does not exist"; nothing is saved then either. On a connection without a
/// transaction of yours, the next statement may fail once in the same way. Until the connection is used again or goes back
/// to its pool, the locks of the call stay. A timeout around the whole transaction is safe.
#[derive(Debug)]
#[non_exhaustive]
pub enum Conn<'c> {
    /// PostgreSQL.
    #[cfg(feature = "postgres")]
    Postgres(&'c mut PgConnection),
    /// SQLite.
    #[cfg(feature = "sqlite")]
    Sqlite(&'c mut SqliteConnection),
}

#[cfg(feature = "postgres")]
impl<'c> From<&'c mut PgConnection> for Conn<'c> {
    fn from(conn: &'c mut PgConnection) -> Self {
        Self::Postgres(conn)
    }
}

#[cfg(feature = "postgres")]
impl<'c> From<&'c mut sqlx::pool::PoolConnection<Postgres>> for Conn<'c> {
    fn from(conn: &'c mut sqlx::pool::PoolConnection<Postgres>) -> Self {
        Self::Postgres(conn)
    }
}

#[cfg(feature = "postgres")]
impl<'c> From<&'c mut sqlx::Transaction<'_, Postgres>> for Conn<'c> {
    fn from(tx: &'c mut sqlx::Transaction<'_, Postgres>) -> Self {
        Self::Postgres(tx)
    }
}

#[cfg(feature = "sqlite")]
impl<'c> From<&'c mut SqliteConnection> for Conn<'c> {
    fn from(conn: &'c mut SqliteConnection) -> Self {
        Self::Sqlite(conn)
    }
}

#[cfg(feature = "sqlite")]
impl<'c> From<&'c mut sqlx::pool::PoolConnection<Sqlite>> for Conn<'c> {
    fn from(conn: &'c mut sqlx::pool::PoolConnection<Sqlite>) -> Self {
        Self::Sqlite(conn)
    }
}

#[cfg(feature = "sqlite")]
impl<'c> From<&'c mut sqlx::Transaction<'_, Sqlite>> for Conn<'c> {
    fn from(tx: &'c mut sqlx::Transaction<'_, Sqlite>) -> Self {
        Self::Sqlite(tx)
    }
}

/// Lets a function that was handed a `Conn` pass it on.
impl<'c> From<&'c mut Conn<'_>> for Conn<'c> {
    fn from(conn: &'c mut Conn<'_>) -> Self {
        conn.reborrow()
    }
}

/// A transaction of ours: the outermost one, or a savepoint inside the caller's. Dropped without
/// [`end`](Tx::end), it rolls back.
pub(crate) enum Tx<'c> {
    #[cfg(feature = "postgres")]
    Postgres(sqlx::Transaction<'c, Postgres>),
    #[cfg(feature = "sqlite")]
    Sqlite(sqlx::Transaction<'c, Sqlite>),
}

impl Tx<'_> {
    pub(crate) fn conn(&mut self) -> Conn<'_> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => Conn::Postgres(tx),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(tx) => Conn::Sqlite(tx),
        }
    }

    /// Commit on `Ok`, roll back on `Err`. A failed rollback does not hide the error that caused it: the connection is
    /// then broken, or the server has rolled back already.
    pub(crate) async fn end<T>(self, result: Result<T>) -> Result<T> {
        match (self, result) {
            #[cfg(feature = "postgres")]
            (Self::Postgres(tx), Ok(value)) => {
                tx.commit().await?;
                Ok(value)
            }
            #[cfg(feature = "sqlite")]
            (Self::Sqlite(tx), Ok(value)) => {
                tx.commit().await?;
                Ok(value)
            }
            #[cfg(feature = "postgres")]
            (Self::Postgres(tx), Err(e)) => {
                tx.rollback().await.ok();
                Err(e)
            }
            #[cfg(feature = "sqlite")]
            (Self::Sqlite(tx), Err(e)) => {
                tx.rollback().await.ok();
                Err(e)
            }
        }
    }
}

type Sql = Cow<'static, str>;

fn sql_str(sql: Sql) -> sqlx::SqlStr {
    match sql {
        Cow::Borrowed(text) => text.into_sql_str(),
        // Built in this module from its own constants: every value is a bound parameter.
        Cow::Owned(text) => AssertSqlSafe(text).into_sql_str(),
    }
}

impl Conn<'_> {
    pub(crate) fn reborrow(&mut self) -> Conn<'_> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => Conn::Postgres(c),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => Conn::Sqlite(c),
        }
    }

    pub(crate) fn is_postgres(&self) -> bool {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => true,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => false,
        }
    }

    pub(crate) fn is_in_transaction(&self) -> bool {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => c.is_in_transaction(),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => c.is_in_transaction(),
        }
    }

    /// Refuses to go on in a transaction of the caller that a failed statement has ended, or will undo: sqlx does not know.
    pub(crate) async fn assert_transaction_alive(&mut self) -> Result<()> {
        if !self.is_in_transaction() {
            return Ok(());
        }
        match self {
            // This read fails then, and so does everything after it. A savepoint would fail too, but sqlx 0.9.1 then rolls
            // back twice: the caller's transaction ends without an error, and what follows is committed one by one.
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => {
                self.execute("select 1", &[]).await?;
            }
            // Inside a transaction SQLite refuses this. If it does not, a failed statement had ended the transaction
            // (`insert or rollback`, a full disk): a savepoint would be a transaction of its own, and committed.
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => {
                if sqlx::raw_sql("begin").execute(&mut **c).await.is_ok() {
                    sqlx::raw_sql("rollback").execute(&mut **c).await?;
                    return Err(Error::Configuration(
                        "SQLite has rolled your transaction back after an earlier error; start it again.".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// A transaction, or a savepoint inside the caller's. On SQLite the outermost one takes the write lock at once: one
    /// that starts by reading could not upgrade once another writer committed, and would fail instead of wait.
    pub(crate) async fn begin(&mut self) -> Result<Tx<'_>> {
        self.assert_transaction_alive().await?;
        Ok(match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => Tx::Postgres(c.begin().await?),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => Tx::Sqlite(if c.is_in_transaction() {
                c.begin().await?
            } else {
                c.begin_with("BEGIN IMMEDIATE").await?
            }),
        })
    }

    pub(crate) async fn execute(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<u64> {
        self.run(sql.into(), args, true).await
    }

    /// As [`execute`](Self::execute), for a statement whose text depends on the size of the input. PostgreSQL would keep a
    /// plan of up to 4 MB for each of the last 100 texts, per connection.
    pub(crate) async fn execute_once(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<u64> {
        self.run(sql.into(), args, false).await
    }

    async fn run(&mut self, sql: Sql, args: &[Val<'_>], keep_prepared: bool) -> Result<u64> {
        let sql = sql_str(sql);
        Ok(match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let query = sqlx::query_with::<Postgres, _>(sql, value::postgres(args)?).persistent(keep_prepared);
                query.execute(&mut **c).await?.rows_affected()
            }
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => {
                let query = sqlx::query_with::<Sqlite, _>(sql, value::sqlite(args)?).persistent(keep_prepared);
                query.execute(&mut **c).await?.rows_affected()
            }
        })
    }

    pub(crate) async fn fetch_all(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<Vec<Row>> {
        self.fetch(sql.into(), args, true).await
    }

    /// As [`fetch_all`](Self::fetch_all), with a plan made for these values. PostgreSQL gives a statement that is kept
    /// prepared one plan for all values after a few executions, and that plan guesses how many rows a range holds: a page
    /// of a long range then reads all of it.
    ///
    /// Measured on the pages of a detailed statement, 220,000 transfers in the table: median 45 ms with the shared plan,
    /// 4 ms with a plan for each page.
    pub(crate) async fn fetch_all_planned(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<Vec<Row>> {
        self.fetch(sql.into(), args, false).await
    }

    async fn fetch(&mut self, sql: Sql, args: &[Val<'_>], keep_prepared: bool) -> Result<Vec<Row>> {
        let sql = sql_str(sql);
        Ok(match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let query = sqlx::query_with::<Postgres, _>(sql, value::postgres(args)?).persistent(keep_prepared);
                query.fetch_all(&mut **c).await?.into_iter().map(Row::Postgres).collect()
            }
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => {
                let query = sqlx::query_with::<Sqlite, _>(sql, value::sqlite(args)?).persistent(keep_prepared);
                query.fetch_all(&mut **c).await?.into_iter().map(Row::Sqlite).collect()
            }
        })
    }

    pub(crate) async fn fetch_optional(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<Option<Row>> {
        let sql = sql_str(sql.into());
        Ok(match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => sqlx::query_with::<Postgres, _>(sql, value::postgres(args)?)
                .fetch_optional(&mut **c)
                .await?
                .map(Row::Postgres),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => sqlx::query_with::<Sqlite, _>(sql, value::sqlite(args)?)
                .fetch_optional(&mut **c)
                .await?
                .map(Row::Sqlite),
        })
    }

    pub(crate) async fn fetch_one(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<Row> {
        self.fetch_optional(sql, args).await?.ok_or(Error::Database(sqlx::Error::RowNotFound))
    }

    /// Whether `sql` returns a row.
    pub(crate) async fn exists(&mut self, sql: impl Into<Sql>, args: &[Val<'_>]) -> Result<bool> {
        Ok(self.fetch_optional(sql, args).await?.is_some())
    }

    /// Calls `each` for every row as it arrives, so a result of any size is never held in memory.
    pub(crate) async fn for_each(
        &mut self,
        sql: impl Into<Sql>,
        args: &[Val<'_>],
        mut each: impl FnMut(Row) -> Result<()>,
    ) -> Result<()> {
        let sql = sql_str(sql.into());
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let mut rows = sqlx::query_with::<Postgres, _>(sql, value::postgres(args)?).fetch(&mut **c);
                while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
                    each(Row::Postgres(row?))?;
                }
            }
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => {
                let mut rows = sqlx::query_with::<Sqlite, _>(sql, value::sqlite(args)?).fetch(&mut **c);
                while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
                    each(Row::Sqlite(row?))?;
                }
            }
        }
        Ok(())
    }

    /// Runs a script of several statements.
    pub(crate) async fn run_script(&mut self, script: &'static str) -> Result<()> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => sqlx::raw_sql(script).execute(&mut **c).await.map(drop)?,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(c) => sqlx::raw_sql(script).execute(&mut **c).await.map(drop)?,
        }
        Ok(())
    }

    /// Shared row lock until the transaction ends. SQLite has no row locks and needs none: it has one writer.
    pub(crate) fn for_share(&self) -> &'static str {
        if self.is_postgres() { " for share" } else { "" }
    }

    /// Exclusive row lock until the transaction ends.
    pub(crate) fn for_update(&self) -> &'static str {
        if self.is_postgres() { " for update" } else { "" }
    }

    /// The lock an update of the row takes by itself, taken before: rows that refer to this one can still be written.
    pub(crate) fn for_no_key_update(&self) -> &'static str {
        if self.is_postgres() { " for no key update" } else { "" }
    }

    /// `column in (the list bound as parameter n)`, for a [`Val::Ids`] or [`Val::Texts`]: one parameter whatever the
    /// length, so no list runs into a limit on parameters.
    pub(crate) fn any(&self, column: &str, n: usize) -> String {
        if self.is_postgres() {
            format!("{column} = any(${n})")
        } else {
            format!("{column} in (select value from json_each(${n}))")
        }
    }

    /// Byte order: PostgreSQL's default collation is not, SQLite's is.
    pub(crate) fn byte_order(&self) -> &'static str {
        if self.is_postgres() { " collate \"C\"" } else { "" }
    }

    /// Some reads happen after waiting for a lock: a close reads balances after the ledger lock, a hold's outcome after
    /// the placement's. Under REPEATABLE READ the snapshot can predate the wait and miss rows that committed meanwhile,
    /// without any error: refuse instead. (SQLite has one writer, which sees everything committed.)
    pub(crate) async fn assert_read_committed(&mut self, what: &str) -> Result<()> {
        if !self.is_postgres() {
            return Ok(());
        }
        let level =
            self.fetch_one("select current_setting('transaction_isolation') as level", &[]).await?.text("level")?;
        if level == "read committed" {
            return Ok(());
        }
        Err(Error::Configuration(format!(
            "{what} must run under READ COMMITTED (got {level}). An outer transaction or SET TRANSACTION chose another level: \
             open the transaction with the default level."
        )))
    }

    /// SQLite enforces foreign keys, among them the composite ones that keep a transfer's accounts and period in its
    /// ledger, only with the `foreign_keys` pragma on.
    pub(crate) async fn assert_foreign_keys(&mut self) -> Result<()> {
        if self.is_postgres() || self.fetch_one("pragma foreign_keys", &[]).await?.int("foreign_keys")? == 1 {
            return Ok(());
        }
        Err(Error::Configuration(
            "SQLite enforces the accounting foreign keys only with the foreign_keys pragma on: enable it on the accounting connection."
                .into(),
        ))
    }
}

/// A stored value this crate cannot read: written by something else, or damaged.
pub(crate) fn unreadable(what: &str, value: &str) -> Error {
    Error::Database(sqlx::Error::Decode(format!("unknown {what} '{value}'").into()))
}

/// A `(type, id)` pair of columns. Half a pair is none: only a raw writer leaves one.
fn reference(row: &Row, kind: &str, id: &str) -> Result<Option<Reference>> {
    Ok(row.opt_text(kind)?.zip(row.opt_text(id)?).map(|(kind, id)| Reference { kind, id }))
}

/// The `meta` column, selected as `cast(meta as text) as meta`.
fn meta(row: &Row) -> Result<Option<serde_json::Value>> {
    row.opt_text("meta")?
        .map(|text| json::decode_meta(&text).map_err(|e| Error::Database(sqlx::Error::Decode(e.into()))))
        .transpose()
}
