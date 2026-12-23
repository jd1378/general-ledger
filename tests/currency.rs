//! CurrencyTest of the PHP package.

mod common;

use common::{Ctx, assert_refused, db_tests, draft, sale};
use general_ledger::Line;

db_tests! {
    async fn a_definition_is_idempotent_and_never_changes(mut ctx: Ctx) {
        assert_eq!(2, ctx.accounting.define_currency(&mut ctx.db, "USD", 2, None).await.unwrap().decimals);
        assert_refused!(ctx.accounting.define_currency(&mut ctx.db, "USD", 3, None).await, InvalidArgument);
    }

    async fn an_unused_currency_can_be_deleted_and_a_used_one_cannot(mut ctx: Ctx) {
        ctx.accounting.define_currency(&mut ctx.db, "ZZZ", 2, None).await.unwrap();
        assert_eq!(2, ctx.accounting.currency(&mut ctx.db, "ZZZ").await.unwrap().unwrap().decimals);

        assert!(ctx.accounting.delete_currency(&mut ctx.db, "ZZZ").await.unwrap());
        assert_eq!(None, ctx.accounting.currency(&mut ctx.db, "ZZZ").await.unwrap());

        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_refused!(ctx.accounting.delete_currency(&mut ctx.db, "USD").await, Database);
        assert!(ctx.accounting.currency(&mut ctx.db, "USD").await.unwrap().is_some());
    }

    /// Not in the PHP package, which asks its model.
    async fn all_currencies_are_listed_by_code(mut ctx: Ctx) {
        let codes: Vec<String> =
            ctx.accounting.currencies(&mut ctx.db).await.unwrap().into_iter().map(|c| c.code).collect();
        assert_eq!(["EUR", "USD", "USDT"], codes[..]);
    }

    async fn codes_and_decimals_are_checked(mut ctx: Ctx) {
        for (code, decimals) in [("USD\n", 2), ("usd", 2), ("X", 2), ("ABC", 9)] {
            assert_refused!(ctx.accounting.define_currency(&mut ctx.db, code, decimals, None).await, InvalidArgument);
        }
    }

    async fn a_definition_that_rolls_back_is_forgotten(mut ctx: Ctx) {
        let mut tx = ctx.db.begin().await;
        ctx.accounting.define_currency(&mut tx, "XYZ", 2, None).await.unwrap();
        assert_eq!(2, ctx.accounting.currency(&mut tx, "XYZ").await.unwrap().unwrap().decimals);
        tx.rollback().await;

        assert_eq!(None, ctx.accounting.currency(&mut ctx.db, "XYZ").await.unwrap());
        assert_refused!(ctx.post(&in_xyz()).await, InvalidEntry, "Unknown currency XYZ");
    }

    async fn a_currency_name_longer_than_its_column_is_refused(mut ctx: Ctx) {
        let name = "x".repeat(256);
        let defined = ctx.accounting.define_currency(&mut ctx.db, "XYZ", 2, Some(&name)).await;
        assert_refused!(defined, InvalidArgument, "at most 255 characters");
    }
}

fn in_xyz() -> general_ledger::EntryDraft {
    draft("t", "1", "p", "2026-03-10", "x")
        .increase(Line::new("1100", 1).currency("XYZ").base_amount(1))
        .and_then(|d| d.increase(Line::new("4000", 1).currency("XYZ").base_amount(1)))
        .unwrap()
}

#[test]
fn a_draft_refuses_a_currency_code_that_is_not_upper_case() {
    let new = || draft("t", "1", "p", "2026-03-10", "x");
    let line = Line::new("1100", 100).currency("usd").base_amount(100);
    assert_refused!(new().increase(line), InvalidArgument, "upper-case");
    assert_refused!(new().exchange_gain("usdt", 1), InvalidArgument, "upper-case");
    assert_refused!(new().exchange_loss("US D", 1), InvalidArgument, "upper-case");
}
