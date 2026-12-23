//! Rules that the tests of the PHP package leave open: each was broken on purpose, and none of those tests noticed.

mod common;

use std::str::FromStr as _;
use std::time::Duration;

use common::race::{after_waiting, rival};
use common::sql_log::{after_first, listen};
use common::{Ctx, assert_refused, day, db_tests, draft, expense, postgres_tests, sale};
use general_ledger::{AccountChange, AccountType, ChartAccount, Error, Line, NewHold, PartyRule, Reference};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{ConnectOptions as _, Connection as _};

db_tests! {
    async fn a_revaluable_account_is_no_exchange_account(mut ctx: Ctx) {
        ctx.seed(&[
            ChartAccount::new("1150", "Euro bank", AccountType::Asset).fixed_currency("EUR"),
            ChartAccount::new("7900", "Exchange", AccountType::Revenue),
        ])
        .await;
        ctx.use_exchange_account(Some("7900")).await;
        // Only a raw write makes such an account revaluable; PostgreSQL refuses that one too.
        if !ctx.is_postgres() {
            ctx.db.exec("update accounting_accounts set revaluable = true where code = '7900'").await;
            let bought = draft("t", "1", "p", "2026-03-01", "Euros")
                .increase(Line::new("1150", 100).currency("EUR").base_amount(110))
                .and_then(|d| d.decrease(("1100", 110)))
                .unwrap();
            assert_refused!(ctx.post(&bought).await, InvalidEntry, "not be revaluable");
        }
    }

    async fn a_hold_takes_no_contra_account(mut ctx: Ctx) {
        let liability = |code: &str| ChartAccount::new(code, code, AccountType::Liability).parties(PartyRule::Required);
        ctx.seed(&[
            liability("2150").never_negative(),
            liability("2151").never_negative().contra(),
            liability("2160"),
            liability("2161").contra(),
        ])
        .await;
        let holds = ctx.accounting.holds(&ctx.ledger);
        for (from, held_in) in [("2151", "2160"), ("2150", "2161")] {
            let hold = NewHold::new(from, held_in, 10).party(&ctx.customer);
            let refused = holds.place(&mut ctx.db, &Reference::new("withdrawal", 1), &hold).await;
            assert_refused!(refused, InvalidEntry, "between two liability accounts");
        }
    }

    async fn a_year_closes_into_no_account_that_cannot_take_it(mut ctx: Ctx) {
        let equity = |code: &str| ChartAccount::new(code, code, AccountType::Equity);
        ctx.seed(&[
            equity("3901").fixed_currency("USD"),
            equity("3902").parties(PartyRule::Required),
            equity("3903").group(),
            equity("3904").parties(PartyRule::Optional),
        ])
        .await;
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S1", 100, "2025-05-01")).await.unwrap();
        for code in ["3901", "3902", "3903"] {
            assert_refused!(ctx.close_year("2025", code).await, InvalidEntry, "Retained earnings must be");
        }
        assert!(ctx.close_year("2025", "3904").await.unwrap().is_some());
    }

    /// Its own date is behind a soft close, and today is before it: the reversal must not come first.
    async fn a_reversal_is_never_dated_before_a_future_entry(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-04-10")).await.unwrap();
        ctx.freeze_at("2026-05-02 10:00:00");
        for month in ["2026-01", "2026-02", "2026-03", "2026-04"] {
            ctx.soft_close(month).await.unwrap();
        }
        ctx.freeze_at("2026-04-05 10:00:00"); // a server whose clock is behind
        let reversal = ctx.reverse(&entry, "test").await;
        assert_refused!(reversal, PeriodClosed, "2026-04-10");
    }

    async fn never_negative_is_not_turned_on_together_with_another_rule(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let both = AccountChange::new().never_negative(true).parties(PartyRule::Optional);
        assert_refused!(ctx.change_account("1100", both).await, ImmutableRecord, "posting rules are fixed");
        assert!(ctx.change_account("1100", AccountChange::new().never_negative(true)).await.unwrap().rules.never_negative);
    }

    async fn a_chart_with_another_contra_flag_is_refused(mut ctx: Ctx) {
        let chart = [ChartAccount::new("2300", "VAT payable", AccountType::Liability).contra()];
        let refused = ctx.accounting.seed_chart(&mut ctx.db, &ctx.ledger, &chart).await;
        assert_refused!(refused, InvalidArgument, "exists with other contra");
    }

    /// Revenue and expenses of the first year add up to nothing: it still has to be closed first.
    async fn a_year_that_nets_to_zero_is_still_closed_first(mut ctx: Ctx) {
        ctx.start_books_on("2024-01-01").await;
        ctx.post(&sale("S1", 100, "2024-05-01")).await.unwrap();
        ctx.post(&expense("E1", 100, "2024-05-02")).await.unwrap();
        ctx.post(&sale("S2", 50, "2025-05-01")).await.unwrap();
        assert_refused!(ctx.close_year("2025", "3900").await, InvalidEntry, "2024");
        ctx.close_year("2024", "3900").await.unwrap().unwrap();
        ctx.close_year("2025", "3900").await.unwrap().unwrap();
    }
}

postgres_tests! {
    /// The guard of the database locks it too, but only when the entry is written: after the balances were read.
    async fn a_posting_locks_the_ledger_before_it_reads_anything_else(mut ctx: Ctx) {
        let (posted, sql) = listen(ctx.accounting.post(&mut ctx.db, &ctx.ledger, &sale("S1", 1, "2026-01-10"))).await;
        posted.unwrap();
        let lock = sql.iter().position(|s| s.contains("accounting_ledgers") && s.ends_with("for share"));
        let accounts = sql.iter().position(|s| s.contains("accounting_accounts"));
        assert!(lock.is_some() && lock < accounts, "{sql:#?}");
    }

    async fn two_reversals_at_once_are_one(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        let mut tx = ctx.db.begin().await;
        let first = accounting.reverse(&mut tx, &ledger, &entry, "first", None, None).await.unwrap();
        let second = accounting.reverse(&mut other, &ledger, &entry, "second", None, None);
        let second = after_waiting(tx, pid, second).await.unwrap();
        assert_eq!((first.id, false), (second.id, second.was_recently_created));
    }

    async fn the_first_posting_of_a_year_decides_for_one_that_waited_for_it(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, day("2026-01-01"), day("2026-01-31")).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        let mut renamed = accounting.clone();
        renamed.config_mut().numbering_series = "GL".into();
        let mut tx = ctx.db.begin().await;
        let first = accounting.post(&mut tx, &ledger, &sale("S1", 100, "2026-01-10")).await.unwrap();
        let sale = sale("S2", 100, "2026-01-10");
        let second = after_waiting(tx, pid, renamed.post(&mut other, &ledger, &sale)).await.unwrap();
        assert_eq!(("JE-2026-000001", "JE-2026-000002"), (first.number.as_deref().unwrap(), second.number.as_deref().unwrap()));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    /// Two of its reads would otherwise see different books, and call a sound ledger broken.
    async fn verify_reads_one_moment(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let (mut other, accounting, ledger) = (ctx.db.connect().await, ctx.accounting.clone(), ctx.ledger.clone());
        let post = async move { accounting.post(&mut other, &ledger, &sale("S2", 100, "2026-01-10")).await };
        let verify = ctx.accounting.verify(&mut ctx.db, None);
        let (report, posted) = after_first("select series, scope, next_value from accounting_sequences", post, verify).await;
        posted.unwrap();
        assert_eq!(Vec::<general_ledger::Breach>::new(), report.unwrap().breaches);
    }

    async fn a_deadlock_can_be_retried(mut ctx: Ctx) {
        let (cash, sales) = (ctx.account("1100").await, ctx.account("4000").await);
        let mut other = ctx.db.connect().await;
        let accounting = ctx.accounting.clone();
        let name = AccountChange::new().name("Another name");
        let (mut one, mut two) = (ctx.db.begin().await, other.begin().await);
        accounting.update_account(&mut one, &cash, &name).await.unwrap();
        accounting.update_account(&mut two, &sales, &name).await.unwrap();
        let (one, two) = tokio::join!(
            async { let result = accounting.update_account(&mut one, &sales, &name).await; one.rollback().await; result },
            async { let result = accounting.update_account(&mut two, &cash, &name).await; two.rollback().await; result },
        );
        let failed = match (one, two) {
            (Err(e), Ok(_)) | (Ok(_), Err(e)) => e,
            other => panic!("expected one deadlock, got {other:?}"),
        };
        assert!(failed.is_retryable() && !failed.is_unique_violation(), "{failed}");
        assert!(matches!(failed, Error::Database(_)));
    }
}

/// Books in a file, as an application keeps them.
async fn in_a_file(body: impl AsyncFnOnce(Ctx, SqliteConnectOptions)) {
    let mut random = [0; 8];
    getrandom::fill(&mut random).unwrap();
    let path = std::env::temp_dir().join(format!("general_ledger_{:016x}.sqlite", u64::from_be_bytes(random)));
    let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
        .unwrap()
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal);
    let ctx = Ctx::new(common::TestDb::Sqlite(options.connect().await.unwrap())).await;
    body(ctx, options).await;
    for end in ["", "-wal", "-shm"] {
        std::fs::remove_file(format!("{}{end}", path.display())).ok();
    }
}

/// A call takes the write lock before it reads. One that reads first could not write once another one has.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writers_of_one_sqlite_file_wait_for_each_other() {
    in_a_file(async |ctx, options| {
        let mut writers = Vec::new();
        for writer in 0..4 {
            let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
            let mut conn = options.connect().await.unwrap();
            writers.push(tokio::spawn(async move {
                for i in 0..25 {
                    accounting
                        .post(&mut conn, &ledger, &sale(&format!("{writer}-{i}"), 1, "2026-01-10"))
                        .await
                        .unwrap();
                }
            }));
        }
        for writer in writers {
            writer.await.unwrap();
        }
        let mut ctx = ctx;
        assert_eq!(100, ctx.bal("1100").await);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_sqlite_database_can_be_retried() {
    in_a_file(async |ctx, options| {
        let mut first = options.connect().await.unwrap();
        let mut second = options.busy_timeout(Duration::from_millis(20)).connect().await.unwrap();
        let writing = first.begin_with("begin immediate").await.unwrap();
        let busy = ctx.accounting.post(&mut second, &ctx.ledger, &sale("S1", 1, "2026-01-10")).await.unwrap_err();
        assert!(busy.is_retryable() && !busy.is_unique_violation(), "{busy}");
        writing.rollback().await.unwrap();
        ctx.accounting.post(&mut second, &ctx.ledger, &sale("S1", 1, "2026-01-10")).await.unwrap();
    })
    .await;
}
