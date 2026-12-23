//! BoundariesTest of the PHP package: the exact edge of each rule (one unit too many, the first and the last day, one
//! changed field). An off-by-one or a dropped condition there would pass every other test. The edges of `verify()` are in
//! tests/reports.rs.

mod common;

use common::{Ctx, TestDb, assert_refused, db_tests, draft, expense, postgres_tests, sale};
use general_ledger::{AccountType, ChartAccount, EntryDraft, Line, PeriodStatus, Reference};

async fn seed_credit(ctx: &mut Ctx) {
    ctx.seed(&[ChartAccount::new("2170", "Customer credit", AccountType::Liability).never_negative()]).await;
}

/// Cash and customer credit, both up or both down.
fn credit(id: &str, date: &str, up: bool, line: impl Fn(&str) -> Line) -> EntryDraft {
    let new = draft("c", id, "credit", date, "Credit");
    let (cash, credit) = (line("1100"), line("2170"));
    if up {
        new.increase(cash).and_then(|d| d.increase(credit))
    } else {
        new.decrease(credit).and_then(|d| d.decrease(cash))
    }
    .unwrap()
}

fn usd(amount: i64) -> impl Fn(&str) -> Line {
    move |code| Line::new(code, amount)
}

fn eur(code: &str) -> Line {
    Line::new(code, 100).currency("EUR").base_amount(110)
}

async fn status(ctx: &mut Ctx, key: &str) -> PeriodStatus {
    ctx.accounting.period(&mut ctx.db, &ctx.ledger, key).await.unwrap().unwrap().status
}

db_tests! {
    async fn overdraft_by_exactly_one_unit_is_refused(mut ctx: Ctx) {
        seed_credit(&mut ctx).await;
        ctx.post(&credit("1", "2026-03-10", true, usd(100))).await.unwrap();
        let refused = ctx.post(&credit("2", "2026-03-10", false, usd(101))).await;
        assert_refused!(refused, InsufficientBalance, "Account 2170 would go to -1 USD on or after 2026-03-10");
        ctx.post(&credit("3", "2026-03-10", false, usd(100))).await.unwrap();
    }

    async fn a_later_decrease_in_another_currency_does_not_block_a_withdrawal(mut ctx: Ctx) {
        seed_credit(&mut ctx).await;
        ctx.post(&credit("1", "2026-03-10", true, usd(100))).await.unwrap();
        ctx.post(&credit("2", "2026-03-10", true, eur)).await.unwrap();
        ctx.post(&credit("3", "2026-03-20", false, eur)).await.unwrap();
        ctx.post(&credit("4", "2026-03-11", false, usd(50))).await.unwrap();
        assert_eq!(4, ctx.entry_count().await);
    }

    async fn a_close_waits_for_the_period_to_end(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();
        assert_refused!(ctx.hard_close("2026-03").await, PeriodNotClosable);
    }

    async fn a_soft_close_waits_for_the_period_to_end(mut ctx: Ctx) {
        ctx.soft_close("2026-01").await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();
        assert_refused!(ctx.soft_close("2026-03").await, PeriodNotClosable);
    }

    async fn the_day_after_a_soft_close_takes_ordinary_entries(mut ctx: Ctx) {
        ctx.soft_close("2026-01").await.unwrap();
        assert!(ctx.post(&sale("S1", 100, "2026-02-01")).await.unwrap().was_recently_created);
    }

    async fn an_adjusting_entry_never_enters_a_hard_closed_period(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        assert_refused!(ctx.post(&sale("S1", 100, "2026-01-31").as_adjusting_entry()).await, PeriodClosed);
    }

    async fn reopening_a_period_leaves_earlier_soft_closes_alone(mut ctx: Ctx) {
        ctx.soft_close("2026-01").await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();
        ctx.reopen("2026-02").await.unwrap();
        assert_eq!(PeriodStatus::SoftClosed, status(&mut ctx, "2026-01").await);
        assert_eq!(PeriodStatus::Open, status(&mut ctx, "2026-02").await);
    }

    async fn retrying_a_key_with_the_opposite_direction_is_a_conflict(mut ctx: Ctx) {
        let new = || draft("k", "1", "p", "2026-03-10", "Sale");
        let up = new().increase(("1100", 100)).unwrap().increase(("4000", 100)).unwrap();
        let down = new().decrease(("1100", 100)).unwrap().decrease(("4000", 100)).unwrap();
        ctx.post(&up).await.unwrap();
        assert_refused!(ctx.post(&down).await, IdempotencyConflict);
    }

    async fn retrying_a_key_for_another_party_is_a_conflict(mut ctx: Ctx) {
        let invoice = |party: &Reference| {
            draft("k", "1", "p", "2026-03-10", "Invoice")
                .increase(Line::new("1200", 100).party(party))
                .and_then(|d| d.increase(("4000", 100)))
                .unwrap()
        };
        let (ours, other) = (invoice(&ctx.customer), invoice(&Reference::new("customer", 2)));
        ctx.post(&ours).await.unwrap();
        assert_refused!(ctx.post(&other).await, IdempotencyConflict);
    }

    async fn retrying_a_key_with_another_base_amount_is_a_conflict(mut ctx: Ctx) {
        let sale = |base: i64| {
            let line = |code: &str| Line::new(code, 100).currency("EUR").base_amount(base);
            draft("k", "1", "p", "2026-03-10", "FX").increase(line("1100")).unwrap().increase(line("4000")).unwrap()
        };
        ctx.post(&sale(110)).await.unwrap();
        assert_refused!(ctx.post(&sale(500)).await, IdempotencyConflict);
    }

    async fn an_account_does_not_go_both_up_and_down_in_one_entry(mut ctx: Ctx) {
        let both = draft("t", "1", "p", "2026-03-10", "x")
            .increase(("1100", 10))
            .and_then(|d| d.increase(("5000", 4)))
            .and_then(|d| d.increase(("2300", 10)))
            .and_then(|d| d.decrease(("1100", 4)))
            .unwrap();
        assert_refused!(ctx.post(&both).await, InvalidEntry, "goes both up and down");
    }

    async fn the_first_day_after_a_hard_close_takes_entries_and_the_last_day_before_does_not(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        ctx.post(&sale("S1", 100, "2026-02-01")).await.unwrap();
        assert_refused!(ctx.post(&sale("S2", 100, "2026-01-31")).await, PeriodClosed);
    }

    async fn a_period_closes_on_the_day_after_it_ends(mut ctx: Ctx) {
        ctx.freeze_at("2026-01-31 23:59:59");
        assert_refused!(ctx.soft_close("2026-01").await, PeriodNotClosable);
        ctx.freeze_at("2026-02-01 00:00:00");
        assert!(ctx.soft_close("2026-01").await.unwrap().is_soft_closed());
        assert!(ctx.hard_close("2026-01").await.unwrap().is_closed());
    }

    async fn periods_soft_close_in_order_and_record_their_reopening(mut ctx: Ctx) {
        assert_refused!(ctx.soft_close("2026-02").await, PeriodNotClosable, "Soft-close 2026-01 before");
        ctx.soft_close("2026-01").await.unwrap();
        assert!(ctx.reopen("2026-01").await.unwrap().reopened_at.is_some());
    }

    async fn a_missing_period_behind_a_hard_close_does_not_reopen(mut ctx: Ctx) {
        ctx.accounting.config_mut().sequential_close = false;
        ctx.hard_close("2026-02").await.unwrap();
        assert_refused!(ctx.reopen("2026-01").await, PeriodNotClosable, "behind a hard close");
    }

    async fn a_year_with_only_expenses_is_closed_before_its_last_period(mut ctx: Ctx) {
        ctx.start_books_on("2025-12-01").await;
        ctx.post(&expense("E1", 100, "2025-12-10")).await.unwrap();
        assert_refused!(ctx.hard_close("2025-12").await, PeriodNotClosable, "year-end close of fiscal year 2025");
        ctx.close_year("2025", "3900").await.unwrap();
        assert!(ctx.hard_close("2025-12").await.unwrap().is_closed());
    }

    async fn an_unchanged_rerun_after_ten_runs_returns_the_tenth(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        let mut last = None;
        for i in 1..=10 {
            ctx.post(&sale(&format!("S{i}"), 100, "2025-05-01")).await.unwrap();
            last = ctx.close_year("2025", "3900").await.unwrap();
        }
        let last = last.unwrap();
        assert_eq!("year_end_close:10", last.purpose);
        assert_eq!(last.id, ctx.close_year("2025", "3900").await.unwrap().unwrap().id);
    }
}

async fn raw_transaction(db: &mut TestDb, statements: &[String]) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await;
    for sql in statements {
        if let Err(e) = tx.try_exec(sql.as_str()).await {
            tx.rollback().await;
            return Err(e);
        }
    }
    tx.commit().await
}

postgres_tests! {
    async fn a_raw_close_with_a_forged_certificate_is_refused(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 500, "2026-01-10")).await.unwrap();
        let (cash, sales) = (ctx.account("1100").await.id, ctx.account("4000").await.id);
        let period = &entry.period_id;
        // What to add to the cash row's (net_amount, base_debit, base_credit), and the claimed number of entries.
        let close = |(net, debit, credit): (i64, i64, i64), count: i64| {
            let row = |account: &str, net: i64, debit: i64, credit: i64| {
                format!(
                    "insert into accounting_period_balances
                        (period_id, account_id, currency, party_key, net_amount, base_debit, base_credit)
                     values ('{period}', '{account}', 'USD', '', {net}, {debit}, {credit})"
                )
            };
            [
                row(&cash, 500 + net, 500 + debit, credit),
                row(&sales, -500, 0, 500),
                format!(
                    "update accounting_periods set status = 'closed', checksum = '{}', entry_count = {count},
                        closed_at = now() where id = '{period}'",
                    "0".repeat(64)
                ),
            ]
        };
        for (what, forged) in [
            ("base_debit", close((0, 7, 0), 1)),
            ("net_amount", close((7, 0, 0), 1)),
            ("entry_count", close((0, 0, 0), 2)),
            ("base_credit", close((0, 0, 7), 1)),
        ] {
            let error = raw_transaction(&mut ctx.db, &forged).await.expect_err(what).to_string();
            assert!(error.contains("accounting:"), "{what}: {error}");
        }
        // The same statements with the true figures pass, so it is the forgery that was refused.
        raw_transaction(&mut ctx.db, &close((0, 0, 0), 1)).await.unwrap();
    }

    async fn raw_entries_outside_their_period_are_refused(mut ctx: Ctx) {
        // Else the guard of the books start refuses the day before the period, as it does in the PHP test.
        ctx.start_books_on("2025-12-01").await;
        let entry = ctx.post(&sale("S1", 500, "2026-01-10")).await.unwrap();
        for (i, day) in ["2026-02-01", "2025-12-31"].into_iter().enumerate() {
            let copy = format!(
                "insert into accounting_entries (id, ledger_id, period_id, entry_date, description, source_type, source_id,
                    purpose, fingerprint, transfer_count, created_at)
                 select '{i:0>26}', ledger_id, period_id, '{day}', description, source_type, 'x{day}', purpose, fingerprint,
                    0, created_at from accounting_entries where id = '{}'",
                entry.id
            );
            let error = raw_transaction(&mut ctx.db, &[copy]).await.expect_err(day).to_string();
            assert!(error.contains("accounting:") && error.contains("period"), "{day}: {error}");
        }
    }
}
