//! Port of tests/Feature/YearEndTest.php.

mod common;

use common::race::{after_waiting, rival};
use common::{Ctx, assert_refused, day, db_tests, draft, expense, postgres_tests, sale};
use general_ledger::{
    AccountChange, AccountType, ChartAccount, Entry, EntryDraft, Line, PeriodStatus, Reference, Result,
};

fn accrual(id: &str, amount: i64, date: &str) -> EntryDraft {
    draft("accrual", id, "accrue", date, "Accrual")
        .increase(("5000", amount))
        .and_then(|d| d.increase(("2300", amount)))
        .unwrap()
}

async fn close_year(ctx: &mut Ctx, year: &str, retained_earnings: &str) -> Result<Option<Entry>> {
    ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, year, retained_earnings, None).await
}

async fn net_income(ctx: &mut Ctx, from: &str, to: &str) -> i64 {
    let statement = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, day(from), day(to)).await;
    statement.unwrap().net_income().unwrap()
}

/// The key of the period an entry is in.
async fn period_of(ctx: &mut Ctx, entry: &Entry) -> String {
    ctx.db.value(format!("select key from accounting_periods where id = '{}'", entry.period_id)).await
}

async fn balances<const N: usize>(ctx: &mut Ctx, codes: [&str; N]) -> [i64; N] {
    let mut balances = [0; N];
    for (balance, code) in balances.iter_mut().zip(codes) {
        *balance = ctx.bal(code).await;
    }
    balances
}

db_tests! {
    async fn soft_close_allows_only_adjusting_entries(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        ctx.soft_close("2026-02").await.unwrap();
        assert_refused!(ctx.post(&sale("late", 100, "2026-02-20")).await, PeriodClosed);

        let accrual = ctx.post(&accrual("feb", 900, "2026-02-28").as_adjusting_entry()).await.unwrap();
        assert!(accrual.is_adjustment);
        assert_eq!("2026-02", period_of(&mut ctx, &accrual).await);
    }

    async fn a_soft_close_can_be_reopened_but_a_hard_close_cannot(mut ctx: Ctx) {
        ctx.soft_close("2026-01").await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();

        ctx.reopen("2026-01").await.unwrap();
        let february = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-02").await.unwrap().unwrap();
        assert_eq!(PeriodStatus::Open, february.status);
        ctx.post(&sale("S1", 100, "2026-01-20")).await.unwrap();

        ctx.hard_close("2026-01").await.unwrap();
        assert_refused!(ctx.reopen("2026-01").await, PeriodNotClosable);
    }

    async fn a_hard_close_needs_earlier_periods_hard_closed(mut ctx: Ctx) {
        ctx.soft_close("2026-01").await.unwrap();
        assert_refused!(ctx.hard_close("2026-02").await, PeriodNotClosable);
    }

    async fn reversal_dating_and_adjustments(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        let sale = ctx.post(&sale("S1", 100, "2026-02-10")).await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();
        assert_eq!(day("2026-03-15"), ctx.reverse(&sale, "refund").await.unwrap().entry_date);

        let accrual = ctx.post(&accrual("x", 900, "2026-02-28").as_adjusting_entry()).await.unwrap();
        let reversal = ctx.reverse_on(&accrual, "wrong amount", "2026-02-28").await.unwrap();
        assert!(reversal.is_adjustment);
        assert_eq!("2026-02", period_of(&mut ctx, &reversal).await);
    }

    async fn closing_a_year_moves_profit_into_retained_earnings(mut ctx: Ctx) {
        ctx.start_books_on("2025-06-01").await;
        ctx.freeze_at("2026-01-15 10:00:00");
        ctx.post(&sale("S1", 10_000, "2025-06-10")).await.unwrap();
        ctx.post(&expense("rent", 3_000, "2025-07-01")).await.unwrap();
        for month in ["2025-06", "2025-07", "2025-08", "2025-09", "2025-10", "2025-11", "2025-12"] {
            ctx.soft_close(month).await.unwrap();
        }
        ctx.post(&accrual("audit1", 500, "2025-12-31").as_adjusting_entry()).await.unwrap();

        let close = close_year(&mut ctx, "2025", "3900").await.unwrap().unwrap();

        assert_eq!(day("2025-12-31"), close.entry_date);
        assert_eq!([0, 0, 6_500], balances(&mut ctx, ["4000", "5000", "3900"]).await);
        assert_eq!(6_500, net_income(&mut ctx, "2025-01-01", "2025-12-31").await);
        assert!(ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap().is_balanced().unwrap());

        ctx.post(&accrual("audit2", 100, "2025-12-31").as_adjusting_entry()).await.unwrap();
        let second = close_year(&mut ctx, "2025", "3900").await.unwrap().unwrap();
        assert_eq!("year_end_close:2", second.purpose);
        assert_eq!(6_400, ctx.bal("3900").await);
        assert_eq!(6_400, net_income(&mut ctx, "2025-01-01", "2025-12-31").await);

        assert_eq!(second.id, close_year(&mut ctx, "2025", "3900").await.unwrap().unwrap().id);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn years_close_in_order_and_are_never_reversed(mut ctx: Ctx) {
        ctx.start_books_on("2025-06-01").await;
        ctx.freeze_at("2027-01-15 10:00:00");
        ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-06-10")).await.unwrap();

        assert_refused!(close_year(&mut ctx, "2026", "3900").await, InvalidEntry, "Close fiscal year 2025 before 2026.");

        let close = close_year(&mut ctx, "2025", "3900").await.unwrap().unwrap();
        close_year(&mut ctx, "2026", "3900").await.unwrap();
        assert_eq!([3_000, 0], balances(&mut ctx, ["3900", "4000"]).await);

        assert_refused!(ctx.reverse(&close, "oops").await, CannotReverse);
    }

    async fn a_year_with_nothing_to_close_does_not_block_the_next(mut ctx: Ctx) {
        ctx.start_books_on("2025-06-01").await;
        ctx.freeze_at("2027-01-15 10:00:00");
        let cancelled = ctx.post(&sale("S1", 1_000, "2025-06-02")).await.unwrap();
        ctx.reverse(&cancelled, "cancelled").await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-06-10")).await.unwrap();

        assert_eq!(None, close_year(&mut ctx, "2025", "3900").await.unwrap());
        close_year(&mut ctx, "2026", "3900").await.unwrap();

        assert_eq!(2_000, ctx.bal("3900").await);
    }

    async fn the_year_end_close_sweeps_the_years_own_rows_once_earlier_years_are_behind_a_hard_close(mut ctx: Ctx) {
        ctx.start_books_on("2025-11-01").await;
        ctx.freeze_at("2027-01-15 10:00:00");
        ctx.post(&sale("S1", 1_000, "2025-11-10")).await.unwrap();
        ctx.post(&expense("E1", 300, "2025-12-10")).await.unwrap();
        close_year(&mut ctx, "2025", "3900").await.unwrap();
        for key in ["2025-11", "2025-12", "2026-01"] {
            ctx.hard_close(key).await.unwrap();
        }
        ctx.post(&sale("S2", 2_000, "2026-02-10")).await.unwrap();
        // Revenue up and down within the year: nothing of it is left to sweep.
        let returned = ctx.post(&sale("S3", 400, "2026-03-10")).await.unwrap();
        ctx.reverse_on(&returned, "returned", "2026-04-01").await.unwrap();

        let close = close_year(&mut ctx, "2026", "3900").await.unwrap().unwrap();

        let sales = ctx.account("4000").await.id;
        let swept = ctx.transfers(&close).await;
        assert_eq!([(&sales, 2_000)], *swept.iter().map(|t| (&t.debit_account_id, t.amount)).collect::<Vec<_>>());
        assert_eq!([0, 0, 2_700], balances(&mut ctx, ["4000", "5000", "3900"]).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn retained_earnings_must_be_a_plain_equity_account(mut ctx: Ctx) {
        let refusal = "Retained earnings must be a postable, unarchived, non-contra equity account open to every currency, \
                       without a required party, that may go negative (a loss).";
        assert_refused!(close_year(&mut ctx, "2025", "4000").await, InvalidEntry, refusal);
    }

    async fn retained_earnings_is_not_a_contra_account(mut ctx: Ctx) {
        ctx.freeze_at("2027-01-15 10:00:00");
        ctx.seed(&[ChartAccount::new("3950", "Drawings", AccountType::Equity).contra()]).await;
        ctx.post(&sale("S1", 1_000, "2026-06-10")).await.unwrap();

        assert_refused!(close_year(&mut ctx, "2026", "3950").await, InvalidEntry, "non-contra");
        assert_eq!(1_000, ctx.bal("4000").await);
    }

    async fn soft_close_and_reopen_record_who_did_them(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        let (customer, clerk) = (ctx.customer.clone(), Reference::new("customer", 2));
        let closed = ctx.accounting.soft_close_period(&mut ctx.db, &ctx.ledger, "2026-02", Some(&customer)).await;
        assert_eq!(Some(&customer), closed.unwrap().soft_closed_by.as_ref());

        ctx.accounting.reopen_period(&mut ctx.db, &ctx.ledger, "2026-02", Some(&clerk)).await.unwrap();
        // The reopen is recorded next to the soft close it undid.
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-02").await.unwrap().unwrap();
        assert_eq!(PeriodStatus::Open, period.status);
        assert_eq!((Some(customer), Some(clerk)), (period.soft_closed_by, period.reopened_by));
        assert!(period.soft_closed_at.is_some());
    }

    async fn a_year_is_not_closed_before_it_ends(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-03-10")).await.unwrap(); // today is 2026-03-15

        assert_refused!(close_year(&mut ctx, "2026", "3900").await, InvalidEntry, "not ended");
        assert_eq!(1_000, ctx.bal("4000").await);
    }

    async fn offsetting_years_still_close_in_order(mut ctx: Ctx) {
        ctx.start_books_on("2024-05-01").await;
        ctx.freeze_at("2027-01-15 10:00:00");
        let returned = ctx.post(&sale("S1", 1_000, "2024-05-01")).await.unwrap();
        ctx.reverse_on(&returned, "returned", "2025-03-01").await.unwrap();

        assert_refused!(close_year(&mut ctx, "2026", "3900").await, InvalidEntry, "2024");
        close_year(&mut ctx, "2024", "3900").await.unwrap();
        close_year(&mut ctx, "2025", "3900").await.unwrap();
        assert_eq!(None, close_year(&mut ctx, "2026", "3900").await.unwrap());
        assert_eq!(0, ctx.bal("3900").await);
    }

    async fn a_hard_close_out_of_order_checks_every_year_it_covers(mut ctx: Ctx) {
        ctx.start_books_on("2024-05-01").await;
        ctx.accounting.config_mut().sequential_close = false;
        ctx.freeze_at("2026-01-15 10:00:00");
        let returned = ctx.post(&sale("S1", 1_000, "2024-05-01")).await.unwrap();
        ctx.reverse_on(&returned, "returned", "2025-03-01").await.unwrap();

        // While 2024 was never swept.
        for key in ["2025-12", "2025-06", "2024-12"] {
            assert_refused!(ctx.hard_close(key).await, PeriodNotClosable, "fiscal year 2024");
        }

        close_year(&mut ctx, "2024", "3900").await.unwrap();
        assert!(ctx.hard_close("2024-12").await.unwrap().is_closed());
        close_year(&mut ctx, "2025", "3900").await.unwrap();
        assert!(ctx.hard_close("2025-12").await.unwrap().is_closed());
        assert_eq!(0, ctx.bal("3900").await);
    }

    async fn retained_earnings_must_be_usable(mut ctx: Ctx) {
        ctx.freeze_at("2027-01-15 10:00:00");
        ctx.post(&sale("S1", 1_000, "2026-06-10")).await.unwrap();
        ctx.change_account("3900", AccountChange::new().archived(true)).await.unwrap();

        assert_refused!(close_year(&mut ctx, "2026", "3900").await, InvalidEntry, "unarchived");
    }

    async fn the_last_period_of_a_year_closes_only_after_the_year_end_close(mut ctx: Ctx) {
        ctx.start_books_on("2025-12-01").await;
        ctx.freeze_at("2026-01-15 10:00:00");
        ctx.post(&sale("S1", 1_000, "2025-12-10")).await.unwrap();

        assert_refused!(ctx.hard_close("2025-12").await, PeriodNotClosable, "year-end close of fiscal year 2025");

        close_year(&mut ctx, "2025", "3900").await.unwrap();
        assert!(ctx.hard_close("2025-12").await.unwrap().is_closed());
        assert_eq!(1_000, ctx.bal("3900").await);
    }

    async fn an_early_year_end_close_is_capped_like_postings(mut ctx: Ctx) {
        let config = ctx.accounting.config_mut();
        (config.allow_early_close, config.max_future_days) = (true, Some(31));

        assert_refused!(close_year(&mut ctx, "2030", "3900").await, InvalidEntry, "days ahead");
    }

    async fn without_sequential_closing_the_year_end_close_reaches_an_idle_last_month(mut ctx: Ctx) {
        ctx.accounting.config_mut().sequential_close = false;
        ctx.freeze_at("2026-11-10 10:00:00");
        ctx.post(&sale("S1", 100, "2026-11-10")).await.unwrap();
        ctx.freeze_at("2027-02-05 10:00:00");
        ctx.soft_close("2027-01").await.unwrap();

        // 2026-12 has no row and lies behind the soft close; the close is dated in it.
        let close = close_year(&mut ctx, "2026", "3900").await.unwrap().unwrap();
        assert_eq!(day("2026-12-31"), close.entry_date);
        assert_eq!(0, ctx.bal_at("4000", "2026-12-31").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn every_run_of_a_year_closes_into_the_same_account(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        close_year(&mut ctx, "2025", "3900").await.unwrap();
        ctx.post(&sale("S2", 100, "2025-12-20")).await.unwrap();

        // A supplement into another equity account would split the year's earnings.
        assert_refused!(close_year(&mut ctx, "2025", "3000").await, InvalidEntry, "closed into 3900");
        close_year(&mut ctx, "2025", "3900").await.unwrap();
        assert_eq!([1_100, 0], balances(&mut ctx, ["3900", "3000"]).await);
    }
}

// Not in PHP, whose tests have one connection: what the exclusive lock is for.
postgres_tests! {
    async fn a_year_end_close_waits_for_a_posting_and_sweeps_it(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S2", 500, "2025-06-11")).await.unwrap();
        let close = ctx.accounting.post_year_end_close(&mut other, &ctx.ledger, "2025", "3900", None);
        after_waiting(tx, pid, close).await.unwrap().unwrap();

        assert_eq!([0, 1_500], balances(&mut ctx, ["4000", "3900"]).await);
    }

    async fn a_posting_waits_for_a_year_end_close_and_is_swept_by_the_next_run(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        let close = ctx.accounting.post_year_end_close(&mut tx, &ctx.ledger, "2025", "3900", None).await;
        let (close, late) = (close.unwrap().unwrap(), sale("S2", 500, "2025-06-11"));
        let late = after_waiting(tx, pid, ctx.accounting.post(&mut other, &ctx.ledger, &late)).await.unwrap();

        assert!(late.id > close.id, "{} {}", late.id, close.id);
        assert_eq!([500, 1_000], balances(&mut ctx, ["4000", "3900"]).await);
        assert_eq!("year_end_close:2", close_year(&mut ctx, "2025", "3900").await.unwrap().unwrap().purpose);
        assert_eq!([0, 1_500], balances(&mut ctx, ["4000", "3900"]).await);
    }

    async fn two_closes_of_a_year_at_once_sweep_it_once(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        let first = ctx.accounting.post_year_end_close(&mut tx, &ctx.ledger, "2025", "3900", None).await;
        let second = ctx.accounting.post_year_end_close(&mut other, &ctx.ledger, "2025", "3900", None);
        let second = after_waiting(tx, pid, second).await.unwrap().unwrap();

        assert_eq!((first.unwrap().unwrap().id, false), (second.id, second.was_recently_created));
        assert_eq!([0, 1_000], balances(&mut ctx, ["4000", "3900"]).await);
    }

    async fn a_revaluation_waits_for_a_posting_and_two_at_once_adjust_once(mut ctx: Ctx) {
        ctx.use_exchange_account(Some("7900")).await;
        ctx.seed(&[
            ChartAccount::new("7900", "Exchange gains and losses", AccountType::Revenue),
            ChartAccount::new("1110", "EUR bank", AccountType::Asset).fixed_currency("EUR").revaluable(),
        ])
        .await;
        let buy = |id: &str| {
            let euros = Line::new("1110", 1_000).currency("EUR").base_amount(1_100);
            draft("fx", id, "buy", "2026-03-10", "Buy EUR").increase(euros).unwrap().decrease(("1100", 1_100)).unwrap()
        };
        let (mut other, pid) = rival(&ctx.db).await;
        ctx.post(&buy("1")).await.unwrap();
        let (march, at_120) = (day("2026-03-15"), |_: &_, _: &str, units: i64| Ok(units * 120 / 100));

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &buy("2")).await.unwrap();
        let run = ctx.accounting.revalue(&mut other, &ctx.ledger, march, at_120, None);
        let run = after_waiting(tx, pid, run).await.unwrap().unwrap();
        assert_eq!([2_400, 200], balances(&mut ctx, ["1110", "7900"]).await);

        ctx.post(&buy("3")).await.unwrap();
        let mut tx = ctx.db.begin().await;
        let first = ctx.accounting.revalue(&mut tx, &ctx.ledger, march, at_120, None).await.unwrap().unwrap();
        assert_eq!("revaluation:2", first.purpose);
        assert!(first.id > run.id);
        let second = ctx.accounting.revalue(&mut other, &ctx.ledger, march, at_120, None);
        let second = after_waiting(tx, pid, second).await.unwrap().unwrap();
        assert_eq!((first.id, false), (second.id, second.was_recently_created));
        assert_eq!([3_600, 300], balances(&mut ctx, ["1110", "7900"]).await);
    }
}
