//! Port of tests/Feature/SequenceTest.php.

mod common;

use common::{Ctx, assert_refused, db_tests, sale, sqlite_tests};
use general_ledger::{Config, Result, format_number};

/// PHP turns numbering on for every test of the file.
fn number_entries(ctx: &mut Ctx) {
    ctx.accounting.config_mut().numbering_enabled = true;
}

/// A number taken in a transaction of its own, which commits.
async fn next_number(ctx: &mut Ctx, series: &str, scope: &str) -> Result<i64> {
    let mut tx = ctx.db.begin().await;
    let number = ctx.accounting.next_number(&mut tx, &ctx.ledger, series, scope).await?;
    tx.commit().await?;
    Ok(number)
}

async fn number_of(ctx: &mut Ctx, id: &str, date: &str) -> Option<String> {
    ctx.post(&sale(id, 100, date)).await.unwrap().number
}

/// The number of the year-end close it posts.
async fn number_of_close(ctx: &mut Ctx, year: &str) -> Option<String> {
    let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, year, "3900", None).await;
    close.unwrap().unwrap().number
}

db_tests! {
    async fn entries_are_not_numbered_by_default(mut ctx: Ctx) {
        assert!(!Config::default().numbering_enabled);
        assert!(!ctx.accounting.config().numbering_enabled);

        assert_eq!(None, number_of(&mut ctx, "S0", "2026-03-10").await);
        assert_eq!(None, number_of(&mut ctx, "S1", "2026-03-10").await);
        assert_eq!(0, ctx.db.int("select count(*) from accounting_sequences where series = '-JE'").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);

        // The journal's series stays reserved, so numbering can be turned on for a later year.
        assert_refused!(next_number(&mut ctx, "JE", "2027").await, InvalidArgument, "numbers journal entries");
    }

    async fn entry_numbers_restart_each_fiscal_year(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.start_books_on("2025-12-01").await;

        assert_eq!(Some("JE-2025-000001"), number_of(&mut ctx, "S1", "2025-12-30").await.as_deref());
        assert_eq!(Some("JE-2026-000001"), number_of(&mut ctx, "S2", "2026-01-02").await.as_deref());
        assert_eq!(Some("JE-2025-000002"), number_of(&mut ctx, "S3", "2025-12-31").await.as_deref());
    }

    async fn numbers_need_a_transaction(mut ctx: Ctx) {
        number_entries(&mut ctx);
        let outside = ctx.accounting.next_number(&mut ctx.db, &ctx.ledger, "INV", "2026").await;
        assert_refused!(outside, Configuration, "inside the transaction that uses it");
    }

    async fn a_rolled_back_number_is_reused(mut ctx: Ctx) {
        number_entries(&mut ctx);
        assert_eq!(1, next_number(&mut ctx, "INV", "2026").await.unwrap());

        // The document fails to save.
        let mut tx = ctx.db.begin().await;
        assert_eq!(2, ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await.unwrap());
        tx.rollback().await;

        assert_eq!(2, next_number(&mut ctx, "INV", "2026").await.unwrap());
    }

    async fn gapless_check_handles_like_wildcards_in_the_series(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.accounting.config_mut().numbering_series = "J_E%".into();
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn the_entry_series_is_not_for_documents(mut ctx: Ctx) {
        number_entries(&mut ctx);
        assert_refused!(next_number(&mut ctx, "JE", "2026").await, InvalidArgument);
    }

    /// PHP calls the allocator behind `nextNumber()`; here that is the only way to take a number.
    async fn the_allocator_refuses_the_entry_series_too(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        // A number taken there would leave a gap in the journal for good.
        assert_refused!(next_number(&mut ctx, "JE", "2026").await, InvalidArgument);
        assert_eq!(2, ctx.db.int("select next_value from accounting_sequences where series = '-JE'").await);
    }

    async fn a_series_never_contains_the_separator(mut ctx: Ctx) {
        number_entries(&mut ctx);
        // ("A-1", "2") and ("A", "1-2") would both print as A-1-2-000001.
        assert_refused!(next_number(&mut ctx, "A-1", "2").await, InvalidArgument, "has no '-'");
        assert_refused!(format_number("A-1", "2", 1), InvalidArgument, "has no '-'");
        assert_eq!(1, next_number(&mut ctx, "A", "1-2").await.unwrap());
    }

    async fn a_fiscal_year_keeps_the_series_it_started_with(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.start_books_on("2025-12-01").await;
        number_of(&mut ctx, "S1", "2025-12-30").await;
        ctx.accounting.config_mut().numbering_series = "GL".into();
        assert_eq!(Some("GL-2026-000001"), number_of(&mut ctx, "S2", "2026-01-02").await.as_deref());
        // 2025's late postings (a late entry, its year-end close) stay in its series.
        assert_eq!(Some("JE-2025-000002"), number_of(&mut ctx, "S3", "2025-12-31").await.as_deref());
        assert_eq!(Some("JE-2025-000003"), number_of_close(&mut ctx, "2025").await.as_deref());
        assert_eq!(Some("GL-2026-000002"), number_of(&mut ctx, "S4", "2026-01-03").await.as_deref());
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);

        // A series that numbered entries is the ledger's, whatever the setting says now.
        for series in ["JE", "GL"] {
            assert_refused!(next_number(&mut ctx, series, "2025").await, InvalidArgument, "numbers journal entries");
        }
    }

    async fn a_fiscal_year_keeps_whether_it_is_numbered(mut ctx: Ctx) {
        ctx.start_books_on("2024-12-01").await;
        assert_eq!(None, number_of(&mut ctx, "S1", "2024-12-30").await);
        ctx.accounting.config_mut().numbering_enabled = true;
        assert_eq!(Some("JE-2025-000001"), number_of(&mut ctx, "S2", "2025-12-30").await.as_deref());
        // Switched on from 2025: 2024's close stays unnumbered, so 2024 has no gap.
        assert_eq!(None, number_of_close(&mut ctx, "2024").await);
        ctx.accounting.config_mut().numbering_enabled = false;
        assert_eq!(None, number_of(&mut ctx, "S3", "2026-01-02").await);
        // Switched off from 2026: 2025's close is still numbered, and 2025 still checked.
        assert_eq!(Some("JE-2025-000002"), number_of_close(&mut ctx, "2025").await.as_deref());
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);

        ctx.db.exec("update accounting_sequences set next_value = next_value + 1 where series = '-JE'").await;
        assert_eq!(
            vec!["numbers_are_gapless: JE-2025-* has 2 entries numbered 1..2 for 3 issued numbers"],
            ctx.breaches().await
        );
    }

    async fn an_entry_series_too_long_for_the_number_is_refused(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.accounting.config_mut().numbering_series = "S".repeat(17);
        assert_refused!(ctx.post(&sale("S1", 10_000, "2026-03-10")).await, InvalidArgument, "too long");
        assert_eq!(0, ctx.entry_count().await);

        ctx.accounting.config_mut().numbering_series = "S".repeat(16);
        let longest = format!("{}-2026-000001", "S".repeat(16));
        assert_eq!(Some(longest), number_of(&mut ctx, "S1", "2026-03-10").await);
    }

    async fn a_year_does_not_continue_a_document_counter(mut ctx: Ctx) {
        number_entries(&mut ctx);
        let mut tx = ctx.db.begin().await;
        for n in 1..=3 {
            assert_eq!(n, ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await.unwrap());
        }
        tx.commit().await.unwrap();

        ctx.accounting.config_mut().numbering_series = "INV".into();
        // Else the journal would start at INV-2026-000004.
        let started = ctx.post(&sale("S1", 10_000, "2026-03-10")).await;
        assert_refused!(started, InvalidEntry, "already issued 3 numbers");
        assert_eq!(0, ctx.entry_count().await);
        assert_eq!(4, ctx.db.int("select next_value from accounting_sequences where series = 'INV'").await);

        ctx.accounting.config_mut().numbering_series = "JE".into();
        assert_eq!(Some("JE-2026-000001"), number_of(&mut ctx, "S1", "2026-03-10").await.as_deref());
    }

    async fn a_series_that_reads_as_false_numbers_the_whole_year(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.accounting.config_mut().numbering_series = "0".into();
        assert_eq!(Some("0-2026-000001"), number_of(&mut ctx, "S1", "2026-03-10").await.as_deref());
        assert_eq!(Some("0-2026-000002"), number_of(&mut ctx, "S2", "2026-03-10").await.as_deref());
    }

    async fn a_years_first_posting_takes_the_lock_every_setting_shares(mut ctx: Ctx) {
        ctx.start_books_on("2025-12-01").await;
        number_of(&mut ctx, "S1", "2025-12-30").await;
        number_entries(&mut ctx);
        number_of(&mut ctx, "S2", "2026-01-02").await;
        number_of(&mut ctx, "S3", "2026-01-03").await;

        // Taken once per year, numbered or not; later postings follow the year without it.
        let locks = "select next_value from accounting_sequences where series = '-' order by scope";
        assert_eq!(vec!["2", "2"], ctx.db.column(locks).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
        assert_refused!(next_number(&mut ctx, "-", "2027").await, InvalidArgument);
    }
}

// PostgreSQL refuses these writes itself.
sqlite_tests! {
    async fn verify_checks_every_series_entries_were_numbered_in(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.post(&sale("S2", 10_000, "2026-03-10")).await.unwrap();
        ctx.accounting.config_mut().numbering_series = "GL".into();
        // As if the setting had changed mid-year before the posting guard existed.
        let ledger = ctx.ledger.id.clone();
        for sql in [
            "update accounting_entries set number = 'GL-2026-000001' where number = 'JE-2026-000002'",
            "update accounting_sequences set next_value = 2 where series = '-JE'",
            &format!(
                "insert into accounting_sequences (ledger_id, series, scope, next_value)
                 values ('{ledger}', '-GL', '2026', 2)"
            ),
        ] {
            assert_eq!(1, ctx.db.exec(sql).await);
        }
        assert_eq!(
            vec!["numbers_are_gapless: fiscal year 2026 is numbered in 2 series (GL, JE)"],
            ctx.breaches().await
        );

        // The old series' counter is still checked: a number taken without an entry is a gap.
        ctx.db.exec("update accounting_sequences set next_value = 3 where series = '-JE'").await;
        let gap = "numbers_are_gapless: JE-2026-* has 1 entries numbered 1..1 for 2 issued numbers";
        assert!(ctx.breaches().await.contains(&gap.to_owned()));
    }

    async fn numbers_swapped_between_two_years_are_reported(mut ctx: Ctx) {
        number_entries(&mut ctx);
        ctx.start_books_on("2025-01-01").await;
        let a = ctx.post(&sale("S1", 100, "2025-12-30")).await.unwrap();
        let b = ctx.post(&sale("S2", 100, "2026-01-02")).await.unwrap();
        let (of_a, of_b) = (a.number.unwrap(), b.number.unwrap());
        for (id, number) in [(&a.id, "x"), (&b.id, &of_a), (&a.id, &of_b)] {
            ctx.db.exec(format!("update accounting_entries set number = '{number}' where id = '{id}'")).await;
        }

        assert_eq!(
            vec![
                "numbers_are_gapless: 1 entries numbered JE-2025-* are of another fiscal year",
                "numbers_are_gapless: 1 entries numbered JE-2026-* are of another fiscal year",
            ],
            ctx.breaches().await
        );
    }

    async fn an_entry_deleted_from_the_middle_leaves_a_reported_gap(mut ctx: Ctx) {
        number_entries(&mut ctx);
        let mut ids = Vec::new();
        for id in ["S1", "S2", "S3"] {
            ids.push(ctx.post(&sale(id, 10_000, "2026-03-10")).await.unwrap().id);
        }
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
        assert_eq!(1, ctx.db.exec(format!("delete from accounting_transfers where entry_id = '{}'", ids[1])).await);
        assert_eq!(1, ctx.db.exec(format!("delete from accounting_entries where id = '{}'", ids[1])).await);

        assert_eq!(
            vec!["numbers_are_gapless: JE-2026-* has 2 entries numbered 1..3 for 3 issued numbers"],
            ctx.breaches().await
        );
    }
}
