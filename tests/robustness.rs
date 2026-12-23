//! RobustnessTest of the PHP package: situations around the books, such as a purge elsewhere or a very large chart. Its
//! tests of `verify()` and of a deleted party are in tests/reports.rs.

mod common;

use common::{Ctx, Kind, assert_refused, day, db_tests, draft, postgres_tests, sale, with_db};
use general_ledger::{
    AccountType, ChartAccount, JalaliMonthlyCalendar, LedgerChange, Line, NewLedger, Period, Result, install,
};
use jiff::{SignedDuration, Timestamp};

async fn prepare(ctx: &mut Ctx, from: &str, to: &str) -> Result<()> {
    ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, day(from), day(to)).await
}

db_tests! {
    async fn reopening_a_period_that_was_never_closed_writes_nothing(mut ctx: Ctx) {
        assert_refused!(ctx.reopen("2099-01").await, PeriodNotClosable, "never closed");
        assert_eq!(0, ctx.count("accounting_periods").await);
        ctx.change_ledger(LedgerChange::new().fiscal_year_start_month(4)).await.unwrap(); // still free to change
    }

    async fn a_currency_known_in_one_database_is_looked_up_again_in_another(mut ctx: Ctx) {
        assert!(ctx.accounting.currency(&mut ctx.db, "USD").await.unwrap().is_some());
        with_db(Kind::Sqlite, |mut tenant| async move {
            install(&mut tenant).await.unwrap();
            assert_eq!(None, ctx.accounting.currency(&mut tenant, "USD").await.unwrap());
            let new = NewLedger::new("Tenant", "USD", day("2026-01-01"), "UTC");
            assert_refused!(ctx.accounting.create_ledger(&mut tenant, &new).await, InvalidEntry, "Unknown currency USD");
        })
        .await;
    }

    async fn a_purge_that_rolls_back_leaves_the_model_saved(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let mut tx = ctx.db.begin().await;
        ctx.accounting.purge_ledger(&mut tx, &ctx.ledger).await.unwrap();
        tx.rollback().await;

        assert_eq!(Some(&ctx.ledger), ctx.accounting.ledger(&mut ctx.db, &ctx.ledger.id).await.unwrap().as_ref());
        assert_eq!(100, ctx.bal("1100").await);
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();
        assert_eq!(None, ctx.accounting.ledger(&mut ctx.db, &ctx.ledger.id).await.unwrap());
    }

    async fn every_operation_on_a_purged_ledger_names_the_reason(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S0", 100, "2026-03-10")).await.unwrap();
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();

        assert_refused!(ctx.post(&sale("S1", 100, "2026-03-10")).await, LedgerNotFound);
        assert_refused!(ctx.reverse(&entry, "typo").await, LedgerNotFound);
        assert_refused!(ctx.soft_close("2026-01").await, LedgerNotFound);
        assert_refused!(ctx.hard_close("2026-01").await, LedgerNotFound);
        assert_refused!(ctx.reopen("2026-01").await, LedgerNotFound);
        assert_refused!(prepare(&mut ctx, "2026-01-01", "2026-02-01").await, LedgerNotFound);
        let chart = [ChartAccount::new("1", "x", AccountType::Asset)];
        let seeded = ctx.accounting.seed_chart(&mut ctx.db, &ctx.ledger, &chart).await;
        assert_refused!(seeded, LedgerNotFound);
        let mut tx = ctx.db.begin().await;
        let number = ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await;
        assert_refused!(number, LedgerNotFound);
        tx.rollback().await;
        let changed = ctx.change_ledger(LedgerChange::new().exchange_account(Some("7900"))).await;
        assert_refused!(changed, LedgerNotFound);
    }

    async fn an_unknown_account_is_an_invalid_entry_wherever_it_is_named(mut ctx: Ctx) {
        let found = ctx.accounting.account(&mut ctx.db, &ctx.ledger, "9999").await;
        assert_refused!(found, InvalidEntry, "Unknown account 9999");
        let chart = [ChartAccount::new("1", "x", AccountType::Asset).parent("9999")];
        let seeded = ctx.accounting.seed_chart(&mut ctx.db, &ctx.ledger, &chart).await;
        assert_refused!(seeded, InvalidEntry, "Unknown account 9999");
    }

    async fn an_error_message_shows_the_start_of_a_large_draft(mut ctx: Ctx) {
        let mut large = draft("t", "1", "p", "2026-03-10", "Large");
        for _ in 0..500 {
            large = large.increase(("1100", 1)).unwrap();
        }
        let error = ctx.post(&large).await.unwrap_err();
        assert!(error.to_string().len() < 2_000);
        assert_refused!(Err::<(), _>(error), InvalidEntry, "... and 480 more lines");
    }

    async fn a_date_before_the_persian_calendar_is_named_as_the_reason(mut ctx: Ctx) {
        let old = NewLedger::new("Old", "USD", day("0600-01-01"), "UTC").calendar(JalaliMonthlyCalendar::NAME);
        let created = ctx.accounting.create_ledger(&mut ctx.db, &old).await;
        assert_refused!(created, InvalidArgument, "starts on 0622-03-21");
    }

    async fn recorded_times_serialize_as_the_same_instant_in_any_timezone(mut ctx: Ctx) {
        if ctx.is_postgres() {
            ctx.db.exec("set timezone = 'Asia/Tokyo'").await;
        }
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let periods: Vec<Period> = ctx.accounting.periods(&mut ctx.db, &ctx.ledger).await.unwrap();

        for (table, read) in [("entries", entry.created_at), ("periods", periods[0].created_at.unwrap())] {
            // Stored as UTC wall time, read back as that instant.
            let stored = ctx.db.value(format!("select created_at from accounting_{table}")).await;
            let stored: Timestamp = format!("{}Z", stored.replace(' ', "T")).parse().unwrap();
            assert_eq!(stored, read, "{table}");
        }
        let now = if ctx.is_postgres() { Timestamp::now() } else { common::utc("2026-03-15 10:00:00") };
        assert!(entry.created_at.duration_since(now).abs() < SignedDuration::from_mins(2), "{}", entry.created_at);
    }

    async fn periods_are_prepared_and_years_closed_within_bounds(mut ctx: Ctx) {
        ctx.accounting.config_mut().max_future_days = None;
        let prepared = prepare(&mut ctx, "2026-01-01", "2300-12-31").await;
        assert_refused!(prepared, InvalidArgument, "most 10 years ahead");
        let posted = ctx.post(&sale("S1", 100, "9999-12-31")).await;
        assert_refused!(posted, InvalidArgument, "not within the years");
        assert_eq!(0, ctx.count("accounting_periods").await);
        assert_refused!(prepare(&mut ctx, "2026-01-01", "2036-03-16").await, InvalidArgument, "until 2036-03-15");
        prepare(&mut ctx, "2026-01-01", "2036-03-15").await.unwrap();
        assert_eq!(123, ctx.count("accounting_periods").await);
    }

    async fn a_currency_deleted_after_it_was_read_is_unknown(mut ctx: Ctx) {
        ctx.accounting.define_currency(&mut ctx.db, "XYZ", 2, None).await.unwrap();
        let mut tx = ctx.db.begin().await;
        assert!(ctx.accounting.currency(&mut tx, "XYZ").await.unwrap().is_some());
        ctx.accounting.delete_currency(&mut tx, "XYZ").await.unwrap();
        tx.commit().await.unwrap();
        ctx.accounting.define_currency(&mut ctx.db, "XYZ", 2, None).await.unwrap();
        assert!(ctx.accounting.currency(&mut ctx.db, "XYZ").await.unwrap().is_some());
        ctx.db.exec("delete from accounting_currencies where code = 'XYZ'").await; // as another process would

        let line = |code: &str| Line::new(code, 1).currency("XYZ").base_amount(1);
        let sale = draft("t", "1", "p", "2026-03-10", "x").increase(line("1100")).unwrap().increase(line("4000")).unwrap();
        assert_refused!(ctx.post(&sale).await, InvalidEntry, "Unknown currency XYZ");
    }
}

postgres_tests! {
    /// A statement takes at most 65,535 parameters.
    async fn a_chart_larger_than_the_parameter_limit_closes_reports_and_purges(mut ctx: Ctx) {
        const ANALYZE: &str = "analyze accounting_accounts, accounting_entries, accounting_transfers, accounting_periods,
            accounting_period_balances, accounting_balance_locks, accounting_sequences, accounting_ledgers";
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.db
            .exec(format!(
                "set session_replication_role = replica;
                 insert into accounting_accounts (id, ledger_id, code, name, type)
                 select lpad(g::text, 26, '0'), '{}', 'x' || g, 'x', 'revenue' from generate_series(1, 66000) g;
                 set session_replication_role = origin; analyze accounting_accounts",
                ctx.ledger.id
            ))
            .await;

        let (from, to) = (day("2026-01-01"), day("2026-01-31"));
        let income = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();
        assert_eq!(100, income.net_income().unwrap());
        assert!(ctx.hard_close("2026-01").await.unwrap().is_closed());
        // One entry over all of them, and its mirror.
        let mut wide = draft("t", "wide", "p", "2026-02-10", "Wide").increase(("1100", 66_000)).unwrap();
        for i in 1..=66_000 {
            wide = wide.increase((format!("x{i}"), 1)).unwrap();
        }
        let wide = ctx.post(&wide).await.unwrap();
        assert_eq!(66_000, wide.transfer_count);
        ctx.reverse(&wide, "test").await.unwrap();
        assert_eq!(100, ctx.bal_at("1100", "2026-02-28").await);
        // Autovacuum's job: without statistics the foreign-key checks scan whole tables.
        ctx.db.exec(ANALYZE).await;
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();
        assert_eq!(0, ctx.count("accounting_accounts").await);
    }
}
