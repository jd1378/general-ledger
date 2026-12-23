//! Port of tests/Feature/PeriodCloseTest.php, without its tests of balances and statements (tests/reports.rs).

mod common;

use common::{Ctx, assert_refused, day, db_tests, sale, utc};
use general_ledger::{AccountChange, Ledger, NewLedger, Period, PeriodStatus, Result};

/// Another ledger, whose books start on `start`.
async fn books_from(ctx: &mut Ctx, name: &str, start: &str) -> Ledger {
    let new = NewLedger::new(name, "USD", day(start), "UTC");
    ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap()
}

async fn prepare(ctx: &mut Ctx, from: &str, to: &str) -> Result<()> {
    ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, day(from), day(to)).await
}

async fn period(ctx: &mut Ctx, key: &str) -> Option<Period> {
    ctx.accounting.period(&mut ctx.db, &ctx.ledger, key).await.unwrap()
}

async fn keys(ctx: &mut Ctx) -> Vec<String> {
    ctx.accounting.periods(&mut ctx.db, &ctx.ledger).await.unwrap().into_iter().map(|p| p.key).collect()
}

/// A stored time to the second, without the fraction PostgreSQL adds.
async fn stored_time(ctx: &mut Ctx, table: &str, column: &str) -> String {
    let sql = format!("select substr(cast({column} as text), 1, 19) from {table}");
    ctx.db.value(sql).await
}

db_tests! {
    async fn a_hard_close_certifies_the_period(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-01-20")).await.unwrap();

        let actor = ctx.customer.clone();
        let closed = ctx.accounting.hard_close_period(&mut ctx.db, &ctx.ledger, "2026-01", Some(&actor)).await;
        let period = closed.unwrap();

        assert!(period.is_closed());
        assert_eq!(Some(2), period.entry_count);
        assert_eq!(64, period.checksum.unwrap().len());
        assert_eq!(Some(actor), period.closed_by);
        let totals = format!("select count(*) from accounting_period_balances where period_id = '{}'", period.id);
        assert_eq!(2, ctx.db.int(totals).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn closing_twice_is_a_no_op(mut ctx: Ctx) {
        let a = ctx.hard_close("2026-01").await.unwrap();
        let b = ctx.hard_close("2026-01").await.unwrap();

        assert!(a.checksum.is_some());
        assert_eq!(a, b);
    }

    async fn nothing_posts_into_or_behind_a_closed_period(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();

        for day in ["2026-01-31", "2025-11-15"] {
            assert_refused!(ctx.post(&sale(&format!("late{day}"), 100, day)).await, PeriodClosed);
        }
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn close_readiness(mut ctx: Ctx) {
        assert_refused!(ctx.hard_close("2026-03").await, PeriodNotClosable, "has not ended yet");
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        assert_refused!(ctx.hard_close("2026-02").await, PeriodNotClosable, "Close 2026-01 before 2026-02");
    }

    async fn no_entry_is_dated_before_the_books_start(mut ctx: Ctx) {
        let ledger = ctx.other_ledger("Started", "UTC").await;

        // A typo for 2026 cannot open a period decades back that every later close would have to close first.
        let old = ctx.accounting.post(&mut ctx.db, &ledger, &sale("old", 100, "1901-01-10")).await;
        assert_refused!(old, PeriodClosed, "before the books start");
    }

    async fn a_month_nobody_posted_in_still_closes_in_order(mut ctx: Ctx) {
        ctx.freeze_at("2026-05-01 10:00:00");
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 100, "2026-03-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();

        assert_refused!(ctx.hard_close("2026-03").await, PeriodNotClosable, "2026-02");
        ctx.post(&sale("S3", 100, "2026-02-10")).await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();
        ctx.hard_close("2026-03").await.unwrap();
        assert_eq!(300, ctx.bal("1100").await);
    }

    async fn prepared_periods_skip_closed_history_and_refuse_a_reversed_range(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();

        prepare(&mut ctx, "2025-06-01", "2026-03-31").await.unwrap();
        assert_eq!(vec!["2026-01", "2026-02", "2026-03"], keys(&mut ctx).await);
        ctx.hard_close("2026-02").await.unwrap(); // no open row behind the close blocks it

        assert_refused!(prepare(&mut ctx, "2027-01-01", "2026-01-01").await, InvalidArgument, "starts after it ends");
    }

    /// A `Period` has no delete; what PHP checks besides that is here.
    async fn a_reopened_period_keeps_its_close_record_and_cannot_be_deleted(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        ctx.soft_close("2026-02").await.unwrap();
        let reopened = ctx.reopen("2026-02").await.unwrap();

        assert_eq!(PeriodStatus::Open, reopened.status);
        assert!(reopened.soft_closed_at.is_some() && reopened.reopened_at.is_some());
        assert_eq!(Some(reopened), period(&mut ctx, "2026-02").await);

        // A period with no history can still go, by a raw delete (the PostgreSQL guard allows that one).
        prepare(&mut ctx, "2026-04-01", "2026-04-30").await.unwrap();
        assert_eq!(1, ctx.db.exec("delete from accounting_periods where key = '2026-04'").await);
        if ctx.is_postgres() {
            ctx.db.try_exec("delete from accounting_periods where key = '2026-02'").await.unwrap_err();
        }
    }

    async fn periods_before_the_books_start_are_not_closed(mut ctx: Ctx) {
        let ledger = books_from(&mut ctx, "Late start", "2026-02-01").await;
        let Ctx { db, accounting, .. } = &mut ctx;
        let soft = accounting.soft_close_period(&mut *db, &ledger, "2026-01", None).await;
        assert_refused!(soft, PeriodNotClosable, "before the books start");
        let hard = accounting.hard_close_period(&mut *db, &ledger, "2026-01", None).await;
        assert_refused!(hard, PeriodNotClosable, "before the books start");

        // Nothing left behind blocks the first real close.
        let first = accounting.hard_close_period(&mut *db, &ledger, "2026-02", None).await.unwrap();
        assert_eq!("2026-02", first.key);
    }

    async fn a_soft_close_of_a_hard_closed_period_is_refused(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        assert_refused!(ctx.soft_close("2026-01").await, PeriodNotClosable, "it cannot be soft-closed");
    }

    async fn a_reopen_before_the_books_start_is_refused_and_leaves_no_row(mut ctx: Ctx) {
        let ledger = books_from(&mut ctx, "Late start", "2019-01-01").await;
        let Ctx { db, accounting, .. } = &mut ctx;
        let reopened = accounting.reopen_period(&mut *db, &ledger, "2018-06", None).await;
        assert_refused!(reopened, PeriodNotClosable, "before the books start");
        assert_eq!(None, accounting.period(&mut *db, &ledger, "2018-06").await.unwrap());

        let first = accounting.hard_close_period(&mut *db, &ledger, "2019-01", None).await.unwrap();
        assert_eq!("2019-01", first.key);
    }

    /// The PHP test starts on the later day already, so it never has a row before the start; this one has twelve.
    async fn rows_left_before_a_moved_start_do_not_block_closes(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        prepare(&mut ctx, "2025-01-01", "2026-02-28").await.unwrap();
        assert_eq!(14, ctx.count("accounting_periods").await);
        ctx.start_books_on("2026-01-01").await; // allowed: nothing is posted yet
        assert_eq!(14, ctx.count("accounting_periods").await);

        assert_eq!(PeriodStatus::SoftClosed, ctx.soft_close("2026-01").await.unwrap().status);
        assert_eq!(PeriodStatus::Closed, ctx.hard_close("2026-01").await.unwrap().status);
        assert_eq!(PeriodStatus::Closed, ctx.hard_close("2026-02").await.unwrap().status);
    }

    async fn a_reopen_behind_a_hard_close_leaves_no_row(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();

        assert_refused!(ctx.reopen("2025-06").await, PeriodNotClosable, "before the books start");

        assert_eq!(None, period(&mut ctx, "2025-06").await);
        assert_eq!("2026-02", ctx.hard_close("2026-02").await.unwrap().key);
    }

    async fn reopening_an_idle_month_reopens_the_later_soft_closes(mut ctx: Ctx) {
        ctx.freeze_at("2026-04-15 10:00:00");
        ctx.post(&sale("S1", 100, "2026-02-10")).await.unwrap();
        for month in ["2026-01", "2026-02", "2026-03"] {
            ctx.soft_close(month).await.unwrap();
        }

        assert_eq!(PeriodStatus::Open, ctx.reopen("2026-01").await.unwrap().status);
        let periods = ctx.accounting.periods(&mut ctx.db, &ctx.ledger).await.unwrap();
        assert_eq!(vec![PeriodStatus::Open; 3], periods.iter().map(|p| p.status).collect::<Vec<_>>());
        ctx.post(&sale("S2", 100, "2026-01-15")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!("2026-02", ctx.hard_close("2026-02").await.unwrap().key);
    }

    async fn no_period_past_a_year_end_closes_before_that_year_is_closed(mut ctx: Ctx) {
        ctx.start_books_on("2025-12-01").await;
        ctx.accounting.config_mut().sequential_close = false;
        ctx.post(&sale("S1", 100, "2025-12-10")).await.unwrap();

        // Closing January would leave 2025's closing date behind a hard close for good.
        let message = "Post the year-end close of fiscal year 2025 before hard-closing 2026-01";
        assert_refused!(ctx.hard_close("2026-01").await, PeriodNotClosable, message);

        let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "2025", "3900", None).await;
        assert!(close.unwrap().unwrap().was_recently_created);
        ctx.hard_close("2026-01").await.unwrap();
        ctx.hard_close("2025-12").await.unwrap();
        assert_eq!((100, 0), (ctx.bal("3900").await, ctx.bal("4000").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    /// The crate reads no timezone but the ledger's. What could still shift a stored time is the timezone of the
    /// database session, so that one is Tokyo's.
    async fn recorded_times_are_utc_instants_whatever_the_app_timezone(mut ctx: Ctx) {
        if ctx.is_postgres() {
            ctx.db.exec("set time zone 'Asia/Tokyo'").await;
        }
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let period = ctx.hard_close("2026-01").await.unwrap();

        for (read, table, column, stamped_by_trigger) in [
            (entry.created_at, "accounting_entries", "created_at", true),
            (period.closed_at.unwrap(), "accounting_periods", "closed_at", true),
            (period.created_at.unwrap(), "accounting_periods", "created_at", false),
        ] {
            // Stored as UTC wall time, read back as that instant.
            let stored = stored_time(&mut ctx, table, column).await;
            assert_eq!(stored, read.strftime("%Y-%m-%d %H:%M:%S").to_string(), "{table}.{column}");
            if ctx.is_postgres() && stamped_by_trigger {
                let off = jiff::Timestamp::now().duration_since(read).as_secs().abs(); // the database clock
                assert!(off < 120, "{table}.{column} is {off} seconds off");
            } else {
                // The frozen test clock, 10:00 UTC, not Tokyo's 19:00.
                assert_eq!("2026-03-15 10:00:00", stored, "{table}.{column}");
            }
        }
    }

    async fn ledgers_and_accounts_record_utc_like_every_other_row(mut ctx: Ctx) {
        if ctx.is_postgres() {
            ctx.db.exec("set time zone 'Asia/Tokyo'").await;
        }
        ctx.freeze_at("2026-03-15 10:00:01.7");
        let ledger = ctx.other_ledger("Another", "Asia/Tehran").await;
        ctx.change_account("1100", AccountChange::new().name("Cash at bank")).await.unwrap();
        let account = ctx.account("1100").await;
        for (read, row) in [
            (ledger.created_at, format!("select created_at from accounting_ledgers where id = '{}'", ledger.id)),
            (account.updated_at, format!("select updated_at from accounting_accounts where id = '{}'", account.id)),
        ] {
            // Whole seconds, cut and not rounded, with no fraction in the text SQLite keeps.
            assert_eq!("2026-03-15 10:00:01", ctx.db.value(row).await);
            assert_eq!(Some(utc("2026-03-15 10:00:01")), read);
        }
    }

    async fn a_close_refused_for_an_earlier_month_writes_no_rows(mut ctx: Ctx) {
        ctx.start_books_on("2016-01-01").await; // a start years too early: every month since must close first
        let rows = ctx.count("accounting_periods").await;

        assert_refused!(ctx.hard_close("2026-02").await, PeriodNotClosable, "Close 2016-01 before 2026-02");
        assert_eq!(rows, ctx.count("accounting_periods").await);

        // The fix while nothing is hard-closed: move the start.
        ctx.start_books_on("2026-01-01").await;
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!(PeriodStatus::Closed, ctx.hard_close("2026-02").await.unwrap().status);
    }

    /// The helpers take a `Date`, never text.
    async fn period_helpers_take_y_m_d_strings(mut ctx: Ctx) {
        prepare(&mut ctx, "2026-03-01", "2026-05-31").await.unwrap();

        assert_eq!(vec!["2026-03", "2026-04", "2026-05"], keys(&mut ctx).await);
        assert_eq!("2026-04", ctx.accounting.period_key(&ctx.ledger, day("2026-04-30")).unwrap());
    }
}
