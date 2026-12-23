//! IdempotencyTest of the PHP package.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft, sale};
use general_ledger::{EntryDraft, Line, Reference};

db_tests! {
    async fn a_retry_returns_the_entry_already_written(mut ctx: Ctx) {
        let first = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let again = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        assert_eq!(first.id, again.id);
        assert!(!again.was_recently_created);
        assert_eq!(1, ctx.entry_count().await);
    }

    async fn reworded_text_reordered_lines_or_another_day_is_still_a_retry(mut ctx: Ctx) {
        let first = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reworded = draft("test_sale", "S1", "issue", "2026-03-11", "Different words")
            .increase(("4000", 10_000))
            .and_then(|d| d.increase(("1100", 10_000)))
            .unwrap();

        assert_eq!(first.id, ctx.post(&reworded).await.unwrap().id);
    }

    async fn same_key_with_different_lines_is_refused(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_refused!(ctx.post(&sale("S1", 12_000, "2026-03-10")).await, IdempotencyConflict);
    }

    async fn an_explicit_base_amount_equal_to_the_amount_is_the_same_line(mut ctx: Ctx) {
        let a = ctx.post(&sale("S1", 500, "2026-03-10")).await.unwrap();
        let explicit = draft("test_sale", "S1", "issue", "2026-03-10", "Sale S1")
            .increase(Line::new("1100", 500).currency("USD").base_amount(500))
            .and_then(|d| d.increase(("4000", 500)))
            .unwrap();

        assert_eq!(a.id, ctx.post(&explicit).await.unwrap().id);
    }

    async fn one_document_can_have_several_purposes(mut ctx: Ctx) {
        let customer = ctx.customer.clone();
        let issue = draft("invoice", "7", "issue", "2026-03-10", "Invoice INV-7")
            .increase(Line::new("1200", 5_000).party(&customer))
            .and_then(|d| d.increase(("4000", 5_000)))
            .unwrap();
        let payment = draft("invoice", "7", "payment", "2026-03-12", "Payment INV-7")
            .increase(("1100", 5_000))
            .and_then(|d| d.decrease(Line::new("1200", 5_000).party(&customer)))
            .unwrap();
        let issue = ctx.post(&issue).await.unwrap();
        let paid = ctx.post(&payment).await.unwrap();

        assert_ne!(issue.id, paid.id);
        assert_eq!("7", paid.source.id);
        assert_eq!(0, ctx.bal_of("1200", &customer).await);
    }

    async fn a_fresh_post_says_it_was_just_written(mut ctx: Ctx) {
        assert!(ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap().was_recently_created);
        assert!(!ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap().was_recently_created);
    }

    async fn a_retry_as_an_adjusting_entry_is_a_conflict(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let adjusting = sale("S1", 10_000, "2026-03-10").as_adjusting_entry();
        assert_refused!(ctx.post(&adjusting).await, IdempotencyConflict);
    }

    async fn keys_are_checked_against_their_columns(mut ctx: Ctx) {
        // A 0x-prefixed 32-byte chain hash fits.
        let hash = format!("0x{}", "a".repeat(64));
        let deposit = draft("chain_tx", &hash, "settle", "2026-03-10", "Deposit")
            .increase(("1100", 100))
            .and_then(|d| d.increase(("4000", 100)))
            .unwrap();
        assert_eq!(hash, ctx.post(&deposit).await.unwrap().source.id);

        for (kind, id, purpose) in [
            ("chain_tx", "a".repeat(129), "settle".to_owned()),
            ("chain_tx", "x".to_owned(), "p".repeat(65)),
            (&*"t".repeat(101), "x".to_owned(), "settle".to_owned()),
        ] {
            let built = EntryDraft::new(&Reference::new(kind, id), purpose, day("2026-03-10"), "x");
            assert_refused!(built, InvalidArgument, "at most");
        }
    }

    async fn a_retry_by_another_actor_is_a_retry_and_keeps_the_first_actor(mut ctx: Ctx) {
        let (alice, bob) = (Reference::new("customer", 2), Reference::new("customer", 3));

        let first = ctx.post(&sale("S1", 10_000, "2026-03-10").by(&alice).unwrap()).await.unwrap();
        let again = ctx.post(&sale("S1", 10_000, "2026-03-10").by(&bob).unwrap()).await.unwrap();

        assert_eq!(first.id, again.id);
        assert!(!again.was_recently_created);
        assert_eq!(Some(alice), again.actor);
    }

    async fn an_account_model_of_another_ledger_is_refused(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let theirs = ctx.accounting.account(&mut ctx.db, &other, "1100").await.unwrap();
        let draft = draft("t", "1", "p", "2026-03-10", "x")
            .increase((&theirs, 500))
            .and_then(|d| d.increase(("4000", 500)))
            .unwrap();

        assert_refused!(ctx.preview(&draft).await, InvalidEntry, "of another ledger");
        assert_refused!(ctx.post(&draft).await, InvalidEntry, "of another ledger");
        assert_eq!(0, ctx.entry_count().await);
    }
}

#[test]
fn an_unsaved_source_is_refused() {
    // A record without a key yet: an empty one.
    let built = EntryDraft::new(&Reference::new("invoice", ""), "issue", day("2026-03-10"), "x");
    assert_refused!(built, InvalidArgument);
}

#[test]
fn package_source_types_are_reserved() {
    for kind in ["accounting_entry", "accounting_fiscal_year", "accounting_revaluation"] {
        let built = EntryDraft::new(&Reference::new(kind, "x"), "issue", day("2026-03-10"), "x");
        assert_refused!(built, InvalidArgument, "reserved");
    }
}

#[test]
fn an_actor_must_be_saved() {
    assert_refused!(sale("S1", 10_000, "2026-03-10").by(&Reference::new("customer", "")), InvalidArgument);
}
