//! The schema is the one the PHP package creates, object by object.

mod common;

use common::{Kind, TestDb, db_tests};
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
