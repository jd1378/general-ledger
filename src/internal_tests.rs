//! Tests of functions the crate keeps to itself, on both databases.

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Ctx, assert_refused, day, db_tests};

use crate::domain::system_entry::{Body, SystemEntry};
use crate::{AccountType, ChartAccount, EntryDraft, Line, NewLedger, PartyRule, Reference, ResolvedLine, TransferKind};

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

    // WalletTest
    async fn only_a_placement_made_by_place_can_end(mut ctx: Ctx) {
        let liability = |code: &str| ChartAccount::new(code, code, AccountType::Liability).parties(PartyRule::Required);
        ctx.seed(&[liability("2150"), liability("2160")]).await;
        let (withdrawal, user) = (Reference::new("withdrawal", "WD-1"), ctx.customer.clone());
        let line = |code: &str, amount| Line::new(code, amount).party(&user);
        // Only holds make such a draft: this stands in for a raw or older writer.
        let by_hand = EntryDraft::for_hold(withdrawal.clone(), "hold", day("2026-03-11"), "By hand".into(), Vec::new())
            .and_then(|d| d.decrease(line("2150", 100)))
            .and_then(|d| d.increase(line("2160", 60)))
            .and_then(|d| d.increase(line("2160", 40).memo("rest")));
        ctx.post(&by_hand.unwrap()).await.unwrap();

        let holds = ctx.accounting.holds(&ctx.ledger);
        let settled = holds.settle(&mut ctx.db, &withdrawal, "1100", None, None, None).await;
        assert_refused!(settled, InvalidEntry, "not placed by Holds::place(): a placement is one transfer");

        let (withdrawal, party) = (Reference::new("withdrawal", "WD-2"), Line::new("2150", 100).party(&user));
        let by_hand = EntryDraft::for_hold(withdrawal.clone(), "hold", day("2026-03-11"), "By hand".into(), Vec::new())
            .and_then(|d| d.decrease(party))
            .and_then(|d| d.increase(line("2160", 100)));
        ctx.post(&by_hand.unwrap()).await.unwrap();
        let released = ctx.accounting.holds(&ctx.ledger).release(&mut ctx.db, &withdrawal, None, None).await;
        assert_refused!(released, InvalidEntry, "the held side names the document as party");
    }
}
