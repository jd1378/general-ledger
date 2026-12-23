//! The schema is the one the PHP package creates, object by object.

mod common;

use common::{Kind, TestDb, db_tests, postgres_tests};
use general_ledger::{Conn, Error, install};

/// Catalog dumps of what the migrations of jd1378/laravel-accounting create, and the queries that made them.
fn reference(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Sqlite => (include_str!("fixtures/dump_sqlite.sql"), include_str!("fixtures/schema_sqlite.txt")),
        Kind::Postgres => (include_str!("fixtures/dump_postgres.sql"), include_str!("fixtures/schema_postgres.txt")),
    }
}

async fn assert_same_as_php(db: &mut TestDb) {
    let (dump, expected) = reference(db.kind());
    let found = db.column(dump).await.join("\n");
    // Line by line first: a readable failure for a schema of 800 lines.
    for (i, (expected, found)) in expected.trim_end().lines().zip(found.trim_end().lines()).enumerate() {
        assert_eq!(expected, found, "line {}", i + 1);
    }
    assert_eq!(expected.trim_end(), found.trim_end());
}

fn script(kind: Kind) -> &'static str {
    match kind {
        Kind::Sqlite => general_ledger::SQLITE_SCHEMA,
        Kind::Postgres => general_ledger::POSTGRES_SCHEMA,
    }
}

db_tests! {
    async fn install_creates_the_schema_of_the_php_package(mut db: TestDb) {
        assert!(install(&mut db).await.unwrap());
        assert_same_as_php(&mut db).await;
    }

    async fn install_leaves_a_complete_schema_alone(mut db: TestDb) {
        // As an application's own migration, or the PHP package, created it.
        db.exec(script(db.kind())).await;
        db.exec("create table accounting_exports (id integer primary key)").await;
        assert!(!install(&mut db).await.unwrap());
        assert!(!install(&mut db).await.unwrap());
        db.exec("drop table accounting_exports").await;
        assert_same_as_php(&mut db).await;
    }

    async fn install_refuses_half_a_schema(mut db: TestDb) {
        assert!(install(&mut db).await.unwrap());
        let (damage, named) = match db.kind() {
            Kind::Sqlite => ("drop index accounting_accounts_parent_id_index", "index accounting_accounts_parent_id_index"),
            Kind::Postgres => (
                "drop trigger accounting_entries_append_only on accounting_entries",
                "trigger accounting_entries.accounting_entries_append_only",
            ),
        };
        db.exec(damage).await;
        let error = install(&mut db).await.unwrap_err();
        assert!(matches!(&error, Error::Configuration(message) if message.contains(named)), "{error}");

        db.exec("drop view accounting_transfer_sides").await;
        db.exec(format!("drop table accounting_transfers{}", if db.kind() == Kind::Postgres { " cascade" } else { "" })).await;
        let error = install(&mut db).await.unwrap_err();
        assert!(matches!(&error, Error::Configuration(message) if message.contains(" more")), "{error}");
    }

    async fn install_belongs_to_the_callers_transaction(mut db: TestDb) {
        let mut tx = db.begin().await;
        assert!(install(&mut tx).await.unwrap());
        tx.rollback().await;
        assert!(install(&mut db).await.unwrap());
        assert_same_as_php(&mut db).await;
    }
}

mod two_processes_may_install_at_once {
    use super::*;

    async fn body(mut db: TestDb) {
        let mut other = db.connect().await;
        let (one, two) = tokio::join!(install(&mut db), install(Conn::from(&mut other)));
        assert_ne!(one.unwrap(), two.unwrap(), "exactly one of them creates it");
        assert_same_as_php(&mut db).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn postgres() {
        common::with_db(Kind::Postgres, body).await;
    }
}

/// The names of a second schema and a role, made from the one of the test: roles belong to the whole server.
async fn names(db: &mut TestDb) -> (String, String, String) {
    let first = db.value("select current_schema()::text").await;
    (first.clone(), format!("{first}_two"), format!("{first}_role"))
}

fn refusal(result: general_ledger::Result<bool>) -> String {
    match result {
        Err(Error::Configuration(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

async fn tables_in(db: &mut TestDb, schema: &str) -> i64 {
    db.int(format!("select count(*) from pg_tables where schemaname = '{}'", schema.replace('\'', "''"))).await
}

postgres_tests! {
    /// A second set of tables in front of the first would look like empty books.
    async fn install_finds_the_books_anywhere_on_the_search_path(mut db: TestDb) {
        let (books, empty, role) = names(&mut db).await;
        assert!(install(&mut db).await.unwrap());
        db.exec(format!("create schema {empty}; create role {role}; grant usage, create on schema {empty} to {role}")).await;
        db.exec(format!("set search_path = {empty}, {books}")).await;
        assert!(!install(&mut db).await.unwrap());

        // PostgreSQL passes over a schema that the role may not use.
        db.exec(format!("set search_path = {books}, {empty}; set role {role}")).await;
        let refused = refusal(install(&mut db).await);
        assert!(refused.contains(&format!("in the schema {books}, which this role may not use")), "{refused}");
        db.exec("reset role").await;
        assert_eq!(0, tables_in(&mut db, &empty).await);

        // Books of another tenant, which the search path does not name, are none of its business.
        db.exec(format!("set search_path = {empty}")).await;
        assert!(install(&mut db).await.unwrap());
        assert!(!install(&mut db).await.unwrap());
        db.exec(format!("set search_path = {books}; drop schema {empty} cascade; drop role {role}")).await;
    }

    async fn install_names_a_search_path_that_leads_nowhere(mut db: TestDb) {
        let (books, ..) = names(&mut db).await;
        db.exec("set search_path = boks").await;
        let refused = refusal(install(&mut db).await);
        assert!(refused.contains("names no schema that exists"), "{refused}");
        db.exec(format!("set search_path = {books}")).await;
        assert!(install(&mut db).await.unwrap());
    }

    async fn install_takes_a_schema_of_any_name(mut db: TestDb) {
        let (first, ..) = names(&mut db).await;
        for name in ["Books", "Quo te", "a.b", "it's", "say \"x\"", "tenant-1", "$user"] {
            let name = format!("{first} {name}");
            let quoted = format!("\"{}\"", name.replace('"', "\"\""));
            db.exec(format!("create schema {quoted}; set search_path = {quoted}")).await;
            assert!(install(&mut db).await.unwrap(), "{name}");
            assert!(!install(&mut db).await.unwrap(), "{name}");
            db.exec(format!("set search_path = {first}, {quoted}")).await;
            assert!(!install(&mut db).await.unwrap(), "{name}");
            assert_eq!(0, tables_in(&mut db, &first).await);
            db.exec(format!("drop schema {quoted} cascade")).await;
        }
    }

    async fn install_refuses_guards_that_are_switched_off(mut db: TestDb) {
        assert!(install(&mut db).await.unwrap());
        for (table, which, named) in [
            ("accounting_entries", "accounting_entries_append_only", "trigger accounting_entries.accounting_entries_append_only"),
            ("accounting_transfers", "user", "trigger accounting_transfers."),
            ("accounting_periods", "all", "constraint accounting_periods.accounting_periods_ledger_id_foreign"),
        ] {
            db.exec(format!("alter table {table} disable trigger {which}")).await;
            let refused = refusal(install(&mut db).await);
            assert!(refused.contains(named), "{refused}");
            db.exec(format!("alter table {table} enable trigger {which}")).await;
            assert!(!install(&mut db).await.unwrap());
        }
    }

    /// The one that waits must see what the other created, whatever isolation level is the default.
    async fn processes_may_install_at_once_under_any_default_isolation(mut db: TestDb) {
        for level in ["repeatable read", "serializable"] {
            let mut others = Vec::new();
            for _ in 0..6 {
                let mut other = db.connect().await;
                other.exec(format!("set default_transaction_isolation = '{level}'")).await;
                others.push(tokio::spawn(async move { install(&mut other).await }));
            }
            let mut created = 0;
            for other in others {
                created += i32::from(other.await.unwrap().unwrap());
            }
            assert_eq!(1, created, "{level}");
            let schema = names(&mut db).await.0;
            db.exec(format!("drop schema {schema} cascade; create schema {schema}")).await;
        }
    }
}
