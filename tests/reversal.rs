//! Port of tests/Feature/ReversalTest.php.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft, expense, sale, sqlite_tests};
use general_ledger::{AccountChange, EntryDraft, Line, PeriodStatus, Reference};

fn invoice(ctx: &Ctx) -> EntryDraft {
    draft("test_invoice", "INV-1", "issue", "2026-03-10", "Invoice")
        .increase(Line::new("1200", 11_000).party(&ctx.customer))
        .and_then(|d| d.increase(("4000", 10_000)))
        .and_then(|d| d.increase(("2300", 1_000)))
        .unwrap()
}

/// An entry of one transfer from cash to sales that says it reverses `reversed`, written around the crate.
fn forged_entry(id: &str, ledger_id: &str, period_id: &str, date: &str, reversed: &str, number: &str) -> String {
    format!(
        "insert into accounting_entries (id, ledger_id, period_id, entry_date, description, source_type, source_id,
             purpose, fingerprint, transfer_count, reverses_entry_id, is_reversal, reversed_is_reversal, created_at,
             number)
         values ('{id}', '{ledger_id}', '{period_id}', '{date}', 'forged', 'raw', '1', 'raw', '{}', 1, '{reversed}',
             true, false, '2026-03-15 10:00:00', {number})",
        "0".repeat(64)
    )
}

db_tests! {
    async fn a_reversal_mirrors_every_transfer_in_the_open_period(mut ctx: Ctx) {
        let invoice = invoice(&ctx);
        let original = ctx.post(&invoice).await.unwrap();

        let reversal = ctx.reverse(&original, "wrong customer").await.unwrap();

        assert_eq!(Some(&original.id), reversal.reverses_entry_id.as_ref());
        assert!(reversal.is_reversal);
        assert_eq!(day("2026-03-10"), reversal.entry_date);
        assert_eq!(original.transfer_count, reversal.transfer_count);
        let (written, mirrored) = (ctx.transfers(&original).await, ctx.transfers(&reversal).await);
        assert_eq!((2, 2), (written.len(), mirrored.len()));
        for (t, m) in written.iter().zip(&mirrored) {
            assert_eq!((&t.debit_account_id, &t.debit_party), (&m.credit_account_id, &m.credit_party));
            assert_eq!((&t.credit_account_id, &t.credit_party), (&m.debit_account_id, &m.debit_party));
            assert_eq!((t.amount, t.base_amount, &t.currency), (m.amount, m.base_amount, &m.currency));
        }
        assert_eq!(0, ctx.bal("1200").await);
        let found = ctx.accounting.reversal_of(&mut ctx.db, &original).await.unwrap();
        assert_eq!(Some(reversal.id), found.map(|e| e.id));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn reversing_twice_returns_the_same_reversal(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        let a = ctx.reverse(&original, "typo").await.unwrap();
        let again = ctx.accounting.entry(&mut ctx.db, &ctx.ledger, &original.id).await.unwrap().unwrap();
        let b = ctx.reverse(&again, "typo again").await.unwrap();

        assert_eq!(a.id, b.id);
        assert_eq!((true, false), (a.was_recently_created, b.was_recently_created));
        assert_eq!(2, ctx.entry_count().await);
    }

    async fn a_reversal_cannot_be_reversed(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reversal = ctx.reverse(&original, "typo").await.unwrap();

        assert_refused!(ctx.reverse(&reversal, "undo the undo").await, CannotReverse);
    }

    async fn a_reversal_needs_a_reason(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_refused!(ctx.reverse(&original, "  ").await, CannotReverse);
    }

    async fn an_archived_account_can_still_be_reversed(mut ctx: Ctx) {
        let original = ctx.post(&expense("rent", 300, "2026-03-10")).await.unwrap();
        ctx.change_account("5000", AccountChange::new().archived(true)).await.unwrap();

        ctx.reverse(&original, "duplicate bill").await.unwrap();

        assert_eq!(0, ctx.bal("5000").await);
    }

    async fn a_reversal_of_a_closed_period_is_dated_today(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();

        assert_eq!(day("2026-03-15"), ctx.reverse(&original, "late find").await.unwrap().entry_date);
    }

    async fn today_is_the_ledgers_day_not_utc(mut ctx: Ctx) {
        // 21:00 UTC on the 14th is 00:30 on the 15th in Tehran.
        ctx.freeze_at("2026-03-14 21:00:00");
        let tehran = ctx.other_ledger("Tehran books", "Asia/Tehran").await;
        let there = ctx.accounting.post(&mut ctx.db, &tehran, &sale("T1", 100, "2026-01-10")).await.unwrap();
        let here = ctx.post(&sale("U1", 100, "2026-01-10")).await.unwrap();
        ctx.accounting.hard_close_period(&mut ctx.db, &tehran, "2026-01", None).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();

        let there = ctx.accounting.reverse(&mut ctx.db, &tehran, &there, "late find", None, None).await.unwrap();
        assert_eq!(day("2026-03-15"), there.entry_date);
        assert_eq!(day("2026-03-14"), ctx.reverse(&here, "late find").await.unwrap().entry_date);
    }

    /// There is no morph map to enforce: the name PHP stores under one is the only name here.
    async fn reversal_works_with_an_enforced_morph_map(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reversal = ctx.reverse(&original, "typo").await.unwrap();
        assert_eq!(Reference::new("accounting_entry", &original.id), reversal.source);
    }

    /// A `Date` cannot be 2026-02-30 or "not-a-date".
    async fn an_explicit_reversal_date_is_checked_like_a_posting_date(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        assert_refused!(ctx.reverse_on(&original, "typo", "2099-01-01").await, InvalidEntry);
        assert_refused!(ctx.reverse_on(&original, "typo", "0000-12-31").await, InvalidArgument);
        assert_eq!(1, ctx.entry_count().await);
    }

    async fn a_reason_too_long_for_the_description_is_refused(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_refused!(ctx.reverse(&original, &"x".repeat(490)).await, CannotReverse);
    }

    async fn a_lowered_line_cap_does_not_block_a_reversal(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 50_000_000_000, "2026-03-10")).await.unwrap();
        ctx.accounting.config_mut().max_line_amount = Some(1_000_000_000);

        ctx.reverse(&original, "wrong amount").await.unwrap();

        assert_eq!(0, ctx.bal("1100").await);
    }

    async fn a_second_reversal_with_another_date_is_refused(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let first = ctx.reverse(&original, "typo").await.unwrap();

        // Same date (or none): the same reversal.
        assert_eq!(first.id, ctx.reverse_on(&original, "typo", "2026-03-10").await.unwrap().id);
        assert_eq!(first.id, ctx.reverse(&original, "typo").await.unwrap().id);

        let message = format!("already reversed by {} on 2026-03-10", first.id);
        assert_refused!(ctx.reverse_on(&original, "late fix", "2026-03-14").await, CannotReverse, &message);
    }

    async fn an_actor_too_long_for_its_columns_is_refused_before_writing(mut ctx: Ctx) {
        let sale = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let actor = Reference::new("user", "a".repeat(65));
        let actor = Some(&actor);

        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        for refused in [
            accounting.reverse(&mut *db, ledger, &sale, "typo", actor, None).await.map(drop),
            accounting.soft_close_period(&mut *db, ledger, "2026-01", actor).await.map(drop),
            accounting.reopen_period(&mut *db, ledger, "2026-01", actor).await.map(drop),
            accounting.hard_close_period(&mut *db, ledger, "2026-01", actor).await.map(drop),
        ] {
            assert_refused!(refused, InvalidArgument, "An actor's key has at most 64 characters.");
        }

        assert_eq!(1, ctx.entry_count().await);
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-01").await.unwrap().unwrap();
        assert_eq!(PeriodStatus::Open, period.status);
    }

    async fn a_reversal_mirrors_the_stored_entry_not_the_relation_the_caller_loaded(mut ctx: Ctx) {
        let invoice = invoice(&ctx);
        let original = ctx.post(&invoice).await.unwrap();
        assert_eq!(2, original.transfer_count);

        // What the caller holds is ignored but for its id.
        let mut stale = original.clone();
        stale.is_reversal = true;
        stale.transfer_count = 1;
        stale.entry_date = day("2026-01-01");
        let reversal = ctx.reverse(&stale, "wrong customer").await.unwrap();

        assert_eq!((2, day("2026-03-10")), (reversal.transfer_count, reversal.entry_date));
        for code in ["1200", "4000", "2300"] {
            assert_eq!(0, ctx.bal(code).await, "{code}");
        }
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_reversal_is_never_dated_before_its_original(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();

        let early = ctx.reverse_on(&original, "typo", "2026-03-01").await;
        assert_refused!(early, CannotReverse, "on or after its original (2026-03-10)");
        assert_eq!(1, ctx.entry_count().await);
        assert_eq!(day("2026-03-10"), ctx.reverse_on(&original, "typo", "2026-03-10").await.unwrap().entry_date);
    }

    async fn an_entry_of_another_ledger_is_not_reversed_through_this_one(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let theirs = ctx.accounting.post(&mut ctx.db, &other, &sale("S1", 10_000, "2026-03-10")).await.unwrap();

        // An id from a request, looked up without a tenant filter.
        assert_refused!(ctx.reverse(&theirs, "crafted id").await, CannotReverse, "is not an entry of ledger");
        assert_eq!(1, ctx.entry_count().await);
    }

    async fn the_database_refuses_a_reversal_of_another_ledgers_entry(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let theirs = ctx.accounting.post(&mut ctx.db, &other, &sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let march = (day("2026-03-01"), day("2026-03-31"));
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, march.0, march.1).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap();

        // The reversal foreign key carries the ledger, on every database.
        let forged = forged_entry(
            &format!("01raw{:021}", 1),
            &ctx.ledger.id,
            &period.id,
            "2026-03-10",
            &theirs.id,
            "null",
        );
        let error = ctx.db.try_exec(forged).await.unwrap_err();
        assert!(error.as_database_error().unwrap().is_foreign_key_violation(), "{error}");
    }
}

// Raw entries need the triggers of PostgreSQL bypassed.
sqlite_tests! {
    async fn a_raw_reversal_dated_before_its_original_is_reported(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let id = format!("01raw{:021}", 1);
        let (cash, sales) = (ctx.account("1100").await.id, ctx.account("4000").await.id);
        let ledger = ctx.ledger.id.clone();
        ctx.db
            .exec(forged_entry(&id, &ledger, &original.period_id, "2026-03-01", &original.id, "'JE-2026-000002'"))
            .await;
        ctx.db.exec("update accounting_sequences set next_value = 3").await;
        ctx.db
            .exec(format!(
                "insert into accounting_transfers (entry_id, ledger_id, entry_date, seq, debit_account_id,
                     credit_account_id, currency, base_currency, amount, base_amount, kind)
                 values ('{id}', '{ledger}', '2026-03-01', 1, '{sales}', '{cash}', 'USD', 'USD', 100, 100, 'normal')"
            ))
            .await;

        assert_eq!(
            vec![format!("reversals_mirror_originals: entry {id} is dated before the entry it reverses")],
            ctx.breaches().await
        );
    }
}
