//! A scenario from its first operation to the dump.

use serde_json::{Value, json};

use crate::Failure;
use crate::dump;
use crate::link::{Database, Link, quote};
use crate::runner::Runner;

const TABLES: &str = "accounting_sequences, accounting_balance_locks, accounting_period_balances, accounting_transfers, accounting_entries, accounting_periods, accounting_accounts, accounting_ledgers, accounting_currencies";

/// Empty books for the next scenario. What is there is wiped: outside memory the database's name must contain "test".
pub async fn reset(database: &mut Database, name: &str) -> Result<(), Failure> {
    if name == "sqlite" {
        *database = Database::open(name).await?;
    } else if !name.rsplit('/').next().unwrap_or_default().contains("test") {
        return Err(format!("Refusing to wipe {name}: its name must contain 'test'.").into());
    }
    let mut link = database.link();
    let installed = if link.is_postgres() {
        "select 1 from information_schema.tables where table_schema = 'public' and table_name = 'accounting_ledgers'"
    } else {
        "select 1 from sqlite_master where name = 'accounting_ledgers'"
    };
    if link.rows(installed).await?.is_empty() {
        general_ledger::install(link.conn()).await?;
    } else if link.is_postgres() {
        link.execute(format!(
            "SET session_replication_role = 'replica'; TRUNCATE {TABLES} RESTART IDENTITY; SET session_replication_role = 'origin'"
        ))
        .await?;
    } else {
        wipe_file(&mut link).await?;
        general_ledger::install(link.conn()).await?;
    }
    Ok(())
}

/// Drops the tables instead of the file: the PHP side may have it open.
async fn wipe_file(link: &mut Link<'_>) -> Result<(), Failure> {
    link.execute("PRAGMA foreign_keys = off").await?;
    for kind in ["view", "table"] {
        let list = format!("select name from sqlite_master where type = {} and name like 'accounting%'", quote(kind));
        for row in link.rows(list).await? {
            link.execute(format!("drop {kind} {}", row[0].as_str().unwrap_or_default())).await?;
        }
    }
    link.execute("PRAGMA foreign_keys = on").await?;
    Ok(())
}

/// Rows another program wrote: `{table: [{column: value}]}`, in an order the foreign keys allow or not.
pub async fn load(link: &mut Link<'_>, rows: &Value) -> Result<(), Failure> {
    let (off, on) = if link.is_postgres() {
        ("SET session_replication_role = 'replica'", "SET session_replication_role = 'origin'")
    } else {
        ("PRAGMA foreign_keys = off", "PRAGMA foreign_keys = on")
    };
    link.execute(off).await?;
    for (table, rows) in rows.as_object().into_iter().flatten() {
        for row in rows.as_array().into_iter().flatten().filter_map(Value::as_object) {
            let columns: Vec<&str> = row.keys().map(String::as_str).collect();
            let values: Vec<String> = row
                .values()
                .map(|value| match value {
                    Value::String(text) => quote(text),
                    other => other.to_string(),
                })
                .collect();
            link.execute(format!(
                "insert into {table} (\"{}\") values ({})",
                columns.join("\", \""),
                values.join(", ")
            ))
            .await?;
        }
    }
    if link.is_postgres() {
        // The ids came with the rows: the next one goes on after them.
        link.execute("select setval(pg_get_serial_sequence('accounting_transfers', 'id'), (select coalesce(max(id), 0) + 1 from accounting_transfers), false)").await?;
    }
    link.execute(on).await?;
    Ok(())
}

/// Runs a whole scenario on an empty database: `{"name", "results", "tables"}`. One with `rows` and a `state` goes on in
/// books another program wrote.
pub async fn run(database: &mut Database, name: &str, scenario: &Value) -> Result<Value, Failure> {
    reset(database, name).await?;
    let mut link = database.link();
    load(&mut link, &scenario["rows"]).await?;
    let mut runner = Runner::new();
    if !scenario["state"].is_null() {
        runner.resume(&mut link, &scenario["state"]).await?;
    }
    runner.configure(&scenario["config"]);
    let mut results = Vec::new();
    for op in scenario["ops"].as_array().into_iter().flatten() {
        results.push(runner.run(&mut link, op).await?);
    }
    let tables = dump::tables(&mut link, &mut runner.names).await?;
    Ok(json!({"name": scenario["name"], "results": results, "tables": tables}))
}
