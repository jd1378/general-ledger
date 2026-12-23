//! Tests of functions the crate keeps to itself, on both databases.

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Ctx, assert_refused, day, db_tests};

use crate::domain::system_entry::{Body, SystemEntry};
use crate::{NewLedger, Reference, ResolvedLine, TransferKind};

fn system_entry(kind: TransferKind) -> SystemEntry {
    let line = |code: &str, amount| ResolvedLine {
        account_code: code.into(),
        currency: "USD".into(),
        amount,
        base_amount: amount,
        party: None,
        memo: None,
        kind,
    };
    SystemEntry {
        source: Reference::new("accounting_test", 1),
        purpose: "p".into(),
        date: day("2026-03-10"),
        description: "x".into(),
        body: Body::Lines(vec![line("1100", 100), line("4000", -100)]),
        adjusting: false,
        actor: None,
        reverses_entry_id: None,
        meta: None,
    }
}

db_tests! {
    // IdempotencyTest
    async fn a_system_entry_replayed_with_another_kind_is_a_conflict(mut ctx: Ctx) {
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let conn = &mut db.into();
        let first = accounting.post_system(conn, ledger, &system_entry(TransferKind::Rounding)).await.unwrap();
        let again = accounting.post_system(conn, ledger, &system_entry(TransferKind::Rounding)).await.unwrap();
        assert_eq!(first.id, again.id);

        let other = accounting.post_system(conn, ledger, &system_entry(TransferKind::ExchangeResult)).await;
        assert_refused!(other, IdempotencyConflict);
    }

    // PeriodCloseTest
    async fn a_day_before_the_books_start_is_not_open(mut ctx: Ctx) {
        let new = NewLedger::new("Later books", "USD", day("2026-03-01"), "UTC");
        let ledger = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        let conn = &mut (&mut ctx.db).into();

        assert!(!ctx.accounting.accepts(conn, &ledger, day("2026-02-15"), false).await.unwrap());
        assert!(ctx.accounting.accepts(conn, &ledger, day("2026-03-01"), false).await.unwrap());
    }
}
