//! The tables, constraints, triggers and functions the books live in.

use std::collections::BTreeSet;

use super::Conn;
use crate::error::{Error, Result};

/// The schema for PostgreSQL as one SQL script, for an application that keeps every schema change in its own
/// migrations: copy it into one, and run it in a transaction. It creates everything in the current schema.
#[cfg(feature = "postgres")]
pub const POSTGRES_SCHEMA: &str = include_str!("schema/postgres.sql");

/// The schema for SQLite as one SQL script. See [`POSTGRES_SCHEMA`].
#[cfg(feature = "sqlite")]
pub const SQLITE_SCHEMA: &str = include_str!("schema/sqlite.sql");

/// Creates the accounting tables, with every constraint and guard, unless they are there already. Returns whether it
/// created them.
///
/// Safe to run on every start, also from several processes at once. A schema made by the Laravel package
/// jd1378/laravel-accounting is the same schema, so it is recognised and left alone. One that is there only in part
/// (a migration that failed halfway, a dropped trigger) is refused: books without their guards look sound and are not.
///
/// On PostgreSQL, run it as the role that owns the tables, not as the application's role: an owner can switch the
/// triggers off.
pub async fn install(conn: impl Into<Conn<'_>>) -> Result<bool> {
    let mut conn = conn.into();
    let mut tx = conn.begin().await?;
    let result = install_in(&mut tx.conn()).await;
    tx.end(result).await
}

async fn install_in(conn: &mut Conn<'_>) -> Result<bool> {
    let (script, query, expected) = files(conn);
    if conn.is_postgres() {
        // Two processes that start at once: the second waits, then finds the schema.
        conn.execute("select pg_advisory_xact_lock(hashtext('accounting_schema'), hashtext(current_schema()))", &[])
            .await?;
    }
    let found: BTreeSet<String> =
        conn.fetch_all(query, &[]).await?.iter().map(|row| row.text("object")).collect::<Result<_>>()?;
    let missing: Vec<&str> = expected.lines().filter(|object| !found.contains(*object)).collect();
    if missing.is_empty() {
        return Ok(false);
    }
    if missing.len() < expected.lines().count() {
        let mut names = missing.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        if missing.len() > 5 {
            names.push_str(&format!(" and {} more", missing.len() - 5));
        }
        return Err(Error::Configuration(format!(
            "The accounting schema is there only in part (missing: {names}). Restore it, or drop what is left of it, before installing."
        )));
    }
    conn.run_script(script).await?;
    Ok(true)
}

/// The script, the query that lists what is there by name, and the names a complete schema has.
fn files(conn: &Conn<'_>) -> (&'static str, &'static str, &'static str) {
    match conn {
        #[cfg(feature = "postgres")]
        Conn::Postgres(_) => {
            (POSTGRES_SCHEMA, include_str!("schema/objects_postgres.sql"), include_str!("schema/objects_postgres.txt"))
        }
        #[cfg(feature = "sqlite")]
        Conn::Sqlite(_) => {
            (SQLITE_SCHEMA, include_str!("schema/objects_sqlite.sql"), include_str!("schema/objects_sqlite.txt"))
        }
    }
}
