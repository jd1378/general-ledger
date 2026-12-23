//! RobustnessTest of the PHP package: situations around the books, such as a purge elsewhere or a very large chart. Its
//! tests of `verify()` and of a deleted party are in tests/reports.rs.

mod common;

use common::sql_log::after_first;
use common::{Ctx, Kind, assert_refused, day, db_tests, draft, expense, postgres_tests, sale, sqlite_tests, with_db};
use general_ledger::{
    AccountChange, AccountType, ChartAccount, Entry, HoldStatus, JalaliMonthlyCalendar, LedgerChange, Line, NewHold,
    NewLedger, PartyRule, Period, Reference, Result, install,
};
use jiff::{SignedDuration, Timestamp};

/// Accounts for a wallet in USDT.
async fn seed_wallet(ctx: &mut Ctx) {
    use AccountType::*;
    ctx.seed(&[
        ChartAccount::new("1150", "Hot wallet", Asset),
        ChartAccount::new("2150", "User balances", Liability).parties(PartyRule::Required).never_negative(),
        ChartAccount::new("2160", "Withdrawals pending", Liability).parties(PartyRule::Required).revaluable(),
        ChartAccount::new("7900", "Exchange", Revenue),
    ])
    .await;
    if ctx.ledger.exchange_account.is_none() {
        ctx.use_exchange_account(Some("7900")).await;
    }
}

/// 100 USDT, carried at 10,000, held for a withdrawal.
async fn foreign_hold(ctx: &mut Ctx, number: &str) -> Reference {
    seed_wallet(ctx).await;
    let usdt = |code: &str| Line::new(code, 100_000_000).currency("USDT").base_amount(10_000);
    let deposit = draft("deposit", number, "in", "2026-03-10", "Deposit")
        .increase(usdt("1150"))
        .and_then(|d| d.increase(usdt("2150").party(&ctx.customer)))
        .unwrap();
    ctx.post(&deposit).await.unwrap();
    let document = Reference::new("invoice", number);
    let hold = NewHold::new("2150", "2160", 100_000_000).party(&ctx.customer).currency("USDT").base_amount(10_000);
    ctx.accounting.holds(&ctx.ledger).place(&mut ctx.db, &document, &hold).await.unwrap();
    document
}

/// Values every foreign balance at one cent for each `per_cent` units.
async fn revalue(ctx: &mut Ctx, per_cent: i64) -> Option<Entry> {
    let today = day("2026-03-15");
    ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, today, |_, _, units| Ok(units / per_cent), None).await.unwrap()
}

async fn prepare(ctx: &mut Ctx, from: &str, to: &str) -> Result<()> {
    ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, day(from), day(to)).await
}

db_tests! {
    async fn a_hold_ends_though_its_accounts_were_archived_or_its_value_passed_the_cap(mut ctx: Ctx) {
        for outcome in ["release", "settle"] {
            let hold = foreign_hold(&mut ctx, &format!("WD-{outcome}")).await;
            revalue(&mut ctx, 5_000).await;
            ctx.accounting.config_mut().max_line_amount = Some(15_000);
            for code in ["2160", "2150"] {
                ctx.change_account(code, AccountChange::new().archived(true)).await.unwrap();
            }

            let Ctx { db, accounting, ledger, .. } = &mut ctx;
            let holds = accounting.holds(ledger);
            if outcome == "release" {
                holds.release(&mut *db, &hold, None, None).await.unwrap();
            } else {
                holds.settle(&mut *db, &hold, "1150", Some(20_000), None, None).await.unwrap();
            }

            assert_eq!(Some(HoldStatus::Ended), holds.status(&mut *db, &hold).await.unwrap());
            assert_eq!(0, ctx.units("2160", "USDT").await);
            ctx.accounting.config_mut().max_line_amount = None;
            for code in ["2160", "2150"] {
                ctx.change_account(code, AccountChange::new().archived(false)).await.unwrap();
            }
        }
    }

    async fn a_settlement_keeps_the_checks_on_what_the_caller_chose(mut ctx: Ctx) {
        let hold = foreign_hold(&mut ctx, "WD-1").await;
        ctx.accounting.config_mut().max_line_amount = Some(15_000);
        let holds = ctx.accounting.holds(&ctx.ledger);
        let mistyped = holds.settle(&mut ctx.db, &hold, "1150", Some(1_000_000), None, None).await;
        assert_refused!(mistyped, InvalidEntry, "exceeds the configured maximum");
        ctx.change_account("1150", AccountChange::new().archived(true)).await.unwrap();
        let holds = ctx.accounting.holds(&ctx.ledger);
        let settled = holds.settle(&mut ctx.db, &hold, "1150", Some(10_000), None, None).await;
        assert_refused!(settled, InvalidEntry, "1150 is archived");
    }

    async fn every_run_of_a_year_closes_into_one_account_even_after_one_that_nets_to_zero(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 100, "2025-05-01")).await.unwrap();
        ctx.post(&expense("E1", 100, "2025-05-01")).await.unwrap();
        ctx.close_year("2025", "3900").await.unwrap();
        ctx.post(&sale("late", 500, "2025-06-01")).await.unwrap();

        assert_refused!(ctx.close_year("2025", "3000").await, InvalidEntry, "was closed into 3900");
        ctx.close_year("2025", "3900").await.unwrap();
        assert_eq!(500, ctx.bal("3900").await);
    }

    async fn retained_earnings_must_be_able_to_take_a_loss(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&expense("E1", 100, "2025-05-01")).await.unwrap();
        ctx.change_account("3900", AccountChange::new().never_negative(true)).await.unwrap();
        assert_refused!(ctx.close_year("2025", "3900").await, InvalidEntry, "may go negative");
    }

    async fn the_year_end_account_cannot_become_never_negative(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 100, "2025-05-01")).await.unwrap();
        ctx.close_year("2025", "3900").await.unwrap();

        let never_negative = || AccountChange::new().never_negative(true);
        // A flag that would stop every later close of the year.
        let changed = ctx.change_account("3900", never_negative()).await;
        assert_refused!(changed, ImmutableRecord, "takes the year-end close");
        ctx.change_account("3000", never_negative()).await.unwrap(); // another equity account may
        ctx.post(&expense("late", 500, "2025-06-01")).await.unwrap();
        ctx.close_year("2025", "3900").await.unwrap();
        assert_eq!(-400, ctx.bal("3900").await);
    }

    async fn revaluing_a_ledger_without_foreign_balances_needs_no_exchange_account(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_eq!(None, ctx.ledger.exchange_account);
        assert_eq!(None, revalue(&mut ctx, 1).await);
    }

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
        assert_refused!(ctx.close_year("2026", "3900").await, LedgerNotFound);
        let holds = ctx.accounting.holds(&ctx.ledger);
        assert_refused!(holds.release(&mut ctx.db, &ctx.customer, None, None).await, LedgerNotFound);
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
        assert_refused!(ctx.close_year("2026", "9999").await, InvalidEntry, "Unknown account 9999");
        let holds = ctx.accounting.holds(&ctx.ledger);
        let placed = holds.place(&mut ctx.db, &ctx.customer, &NewHold::new("9999", "9999", 1)).await;
        assert_refused!(placed, InvalidEntry, "Unknown account 9999");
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
        let starting = |on: &str| NewLedger::new("Old", "USD", day(on), "UTC").calendar(JalaliMonthlyCalendar::NAME);
        // The first day it names is the first day it accepts.
        let first = ctx.accounting.create_ledger(&mut ctx.db, &starting("0622-03-21")).await.unwrap();
        assert_eq!("0001-01", ctx.accounting.period_key(&first, day("0622-03-21")).unwrap());
        let created = ctx.accounting.create_ledger(&mut ctx.db, &starting("0622-03-20")).await;
        assert_refused!(created, InvalidArgument, "starts on 0622-03-21 (got 0622-03-20)");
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
        assert_refused!(ctx.close_year("0000", "3900").await, InvalidArgument, "Fiscal year 0000");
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

sqlite_tests! {
    // PostgreSQL stamps created_at itself.
    async fn an_unchanged_rerun_returns_the_latest_run_whatever_the_writers_clock(mut ctx: Ctx) {
        foreign_hold(&mut ctx, "WD-1").await;
        ctx.freeze_at("2026-03-15 10:10:00"); // a server ten minutes ahead
        revalue(&mut ctx, 5_000).await;
        ctx.freeze_at("2026-03-15 10:00:00");
        let second = revalue(&mut ctx, 8_000).await.unwrap();
        assert_eq!(second.id, revalue(&mut ctx, 8_000).await.unwrap().id);
    }
}

postgres_tests! {
    /// In PHP a query listener closes the year; here a second connection does, right after the first read of the entries.
    async fn an_income_statement_is_not_emptied_by_a_close_that_commits_while_it_reads(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 1_000, "2025-05-01")).await.unwrap();
        ctx.post(&expense("E1", 400, "2025-05-01")).await.unwrap();
        let (mut other, accounting, ledger) = (ctx.db.connect().await, ctx.accounting.clone(), ctx.ledger.clone());
        let close = async move { accounting.post_year_end_close(&mut other, &ledger, "2025", "3900", None).await };

        let (from, to) = (day("2025-01-01"), day("2025-12-31"));
        let read = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, from, to);
        let (income, closed) = after_first("accounting_entries", close, read).await;

        assert!(closed.unwrap().is_some());
        assert_eq!(600, income.unwrap().net_income().unwrap());
        assert_eq!(600, ctx.bal("3900").await);
    }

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
