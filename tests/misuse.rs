//! Easy mistakes of an application, and input it did not expect: each is refused or does no harm.

mod common;

use common::{Ctx, day, db_tests, draft, postgres_tests, sale, sqlite_tests};
use general_ledger::*;
use jiff::civil::Date;

/// Turns the right bounds of a period into wrong ones.
type Mistake = fn(Date, Date) -> (Date, Date);

/// A calendar whose bounds, of periods or of fiscal years, are wrong in one of the ways one gets them wrong.
#[derive(Debug)]
struct Wrong {
    months: MonthlyCalendar,
    bounds: Mistake,
    years: Mistake,
}

const RIGHT: Mistake = |start, end| (start, end);

const MISTAKES: [(&str, Mistake); 5] = [
    ("the last day as the end", |start, end| (start, end.yesterday().unwrap())),
    ("a day too many", |start, end| (start, end.tomorrow().unwrap())),
    ("a day too early", |start, end| (start.yesterday().unwrap(), end)),
    ("a day too late", |start, end| (start.tomorrow().unwrap(), end)),
    ("the wrong way round", |start, end| (end, start)),
];

impl PeriodCalendar for Wrong {
    fn key(&self, date: Date) -> Result<String> {
        self.months.key(date)
    }
    fn bounds(&self, key: &str) -> Result<(Date, Date)> {
        self.months.bounds(key).map(|(start, end)| (self.bounds)(start, end))
    }
    fn fiscal_year(&self, key: &str) -> Result<String> {
        self.months.fiscal_year(key)
    }
    fn fiscal_year_bounds(&self, year: &str) -> Result<(Date, Date)> {
        self.months.fiscal_year_bounds(year).map(|(start, end)| (self.years)(start, end))
    }
}

fn users(code: &str) -> ChartAccount {
    ChartAccount::new(code, code, AccountType::Liability).parties(PartyRule::Required)
}

db_tests! {
    async fn a_calendar_with_wrong_bounds_is_refused_by_name(mut ctx: Ctx) {
        for (mistake, bounds) in MISTAKES {
            let accounting = ctx
                .accounting
                .clone()
                .with_calendar(mistake, move |month| Ok(Wrong { months: MonthlyCalendar::new(month)?, bounds, years: RIGHT }));
            let new = NewLedger::new(mistake, "USD", day("2026-01-01"), "UTC").calendar(mistake);
            let ledger = accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
            accounting.seed_chart(&mut ctx.db, &ledger, &common::chart()).await.unwrap();

            let db = &mut ctx.db;
            for (call, error) in [
                ("post", accounting.post(&mut *db, &ledger, &sale("1", 100, "2026-01-31")).await.err()),
                ("prepare", accounting.prepare_periods(&mut *db, &ledger, day("2026-01-31"), day("2026-03-01")).await.err()),
                ("soft close", accounting.soft_close_period(&mut *db, &ledger, "2026-01", None).await.err()),
                // Walks over the months before it.
                ("hard close", accounting.hard_close_period(&mut *db, &ledger, "2026-02", None).await.err()),
            ] {
                assert!(matches!(error, Some(Error::Configuration(_))), "{mistake}, {call}: {error:?}");
            }
            assert_eq!([""; 0], accounting.periods(&mut *db, &ledger).await.unwrap().iter().map(|p| &p.key).collect::<Vec<_>>()[..]);
        }
    }

    // With the last day as the end, the close would leave out what was posted on it, for good.
    async fn a_calendar_with_wrong_years_is_refused_by_name(mut ctx: Ctx) {
        ctx.freeze_at("2027-01-05 10:00:00");
        for (mistake, years) in MISTAKES {
            // The periods are there already, from before the mistake was made.
            let with = |years: Mistake| {
                ctx.accounting.clone().with_calendar(mistake, move |month| {
                    Ok(Wrong { months: MonthlyCalendar::new(month)?, bounds: RIGHT, years })
                })
            };
            let (right, wrong) = (with(RIGHT), with(years));
            let new = NewLedger::new(mistake, "USD", day("2026-12-01"), "UTC").calendar(mistake);
            let ledger = right.create_ledger(&mut ctx.db, &new).await.unwrap();
            right.seed_chart(&mut ctx.db, &ledger, &common::chart()).await.unwrap();
            for (id, date) in [("1", "2026-12-10"), ("2", "2026-12-31")] {
                right.post(&mut ctx.db, &ledger, &sale(id, 100, date)).await.unwrap();
            }

            let db = &mut ctx.db;
            for (call, error) in [
                ("post", wrong.post(&mut *db, &ledger, &sale("3", 100, "2027-01-01")).await.err()),
                ("year-end close", wrong.post_year_end_close(&mut *db, &ledger, "2026", "3900", None).await.err()),
                ("hard close", wrong.hard_close_period(&mut *db, &ledger, "2026-12", None).await.err()),
            ] {
                assert!(matches!(error, Some(Error::Configuration(_))), "{mistake}, {call}: {error:?}");
            }
            let closed = right.post_year_end_close(&mut *db, &ledger, "2026", "3900", None).await.unwrap().unwrap();
            assert_eq!(day("2026-12-31"), closed.entry_date);
            right.hard_close_period(&mut *db, &ledger, "2026-12", None).await.unwrap();
        }
    }

    // Bounds that cannot be checked are no mistake: a calendar may begin in the middle of a month and of a year.
    async fn a_calendar_that_cannot_name_a_first_day_is_no_mistake(mut ctx: Ctx) {
        #[derive(Debug)]
        struct Since(Date, MonthlyCalendar);
        impl PeriodCalendar for Since {
            fn key(&self, date: Date) -> Result<String> {
                if date < self.0 {
                    return Err(Error::InvalidArgument(format!("{date} is before this calendar.")));
                }
                self.1.key(date)
            }
            fn bounds(&self, key: &str) -> Result<(Date, Date)> {
                self.1.bounds(key)
            }
            fn fiscal_year(&self, key: &str) -> Result<String> {
                self.1.fiscal_year(key)
            }
            fn fiscal_year_bounds(&self, year: &str) -> Result<(Date, Date)> {
                self.1.fiscal_year_bounds(year)
            }
        }
        let accounting = ctx
            .accounting
            .clone()
            .with_calendar("since", |month| Ok(Since(day("2026-01-10"), MonthlyCalendar::new(month)?)));
        let new = NewLedger::new("Since", "USD", day("2026-01-10"), "UTC").calendar("since");
        let ledger = accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        accounting.seed_chart(&mut ctx.db, &ledger, &common::chart()).await.unwrap();
        accounting.post(&mut ctx.db, &ledger, &sale("1", 100, "2026-01-15")).await.unwrap();
        accounting.hard_close_period(&mut ctx.db, &ledger, "2026-01", None).await.unwrap();
        assert!(accounting.verify(&mut ctx.db, Some(&[&ledger.id])).await.unwrap().ok());
    }

    async fn a_preview_shows_what_posting_would_store(mut ctx: Ctx) {
        let old = ctx.ledger.clone();
        ctx.change_ledger(LedgerChange::new().base_currency("EUR")).await.unwrap();
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let sale = sale("1", 100, "2026-03-10");
        let preview = accounting.preview(&mut *db, &old, &sale).await.unwrap();
        let entry = accounting.post(&mut *db, &old, &sale).await.unwrap();
        let stored = accounting.transfers(&mut *db, &entry).await.unwrap();
        assert_eq!(("EUR", "EUR"), (preview.transfers[0].currency.as_str(), stored[0].currency.as_str()));
        accounting.purge_ledger(&mut *db, ledger).await.unwrap();
        let gone = accounting.preview(&mut *db, &old, &sale).await;
        assert!(matches!(gone, Err(Error::LedgerNotFound(_))), "{gone:?}");
    }

    async fn reports_refuse_a_ledger_that_is_not_in_this_database(mut ctx: Ctx) {
        ctx.post(&sale("1", 100, "2026-03-10")).await.unwrap();
        let cash = ctx.account("1100").await;
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        // Now as a ledger of one tenant used with the connection of another.
        accounting.purge_ledger(&mut *db, ledger).await.unwrap();

        let (from, to) = (day("2026-01-01"), day("2026-12-31"));
        for (report, error) in [
            ("trial_balance", accounting.trial_balance(&mut *db, ledger, None).await.err()),
            ("income_statement", accounting.income_statement(&mut *db, ledger, from, to).await.err()),
            ("journal", accounting.journal(&mut *db, ledger, from, to, None, 10).await.err()),
            ("base_balance", accounting.base_balance(&mut *db, &cash, None, None).await.err()),
            ("balance", accounting.balance(&mut *db, &cash, None, None, Some("USD")).await.err()),
            ("balances", accounting.balances(&mut *db, &cash, None, None).await.err()),
            ("statement", accounting.statement(&mut *db, &cash, from, to, StatementOptions::default()).await.err()),
        ] {
            assert!(matches!(error, Some(Error::LedgerNotFound(_))), "{report}: {error:?}");
        }
    }

    async fn an_account_loaded_before_a_change_shows_the_same_balance(mut ctx: Ctx) {
        let old = ctx.account("5000").await;
        let new = ctx.change_account("5000", AccountChange::new().contra(true)).await.unwrap();
        ctx.post(
            &draft("d", "1", "p", "2026-03-10", "x").increase(("5000", 7)).unwrap().increase(("1100", 7)).unwrap(),
        )
        .await
        .unwrap();

        let Ctx { db, accounting, .. } = &mut ctx;
        let balance = accounting.balance(&mut *db, &new, None, None, None).await.unwrap();
        assert_eq!(7, balance.amount);
        assert_eq!(balance, accounting.balance(&mut *db, &old, None, None, None).await.unwrap());
        assert_eq!(vec![balance], accounting.balances(&mut *db, &old, None, None).await.unwrap());
        assert_eq!(7, accounting.base_balance(&mut *db, &old, None, None).await.unwrap());
        let (from, to) = (day("2026-01-01"), day("2026-12-31"));
        let statement = accounting.statement(&mut *db, &old, from, to, StatementOptions::default()).await.unwrap();
        let lines: Vec<StatementLine> = futures_util::TryStreamExt::try_collect(statement.lines(&mut *db)).await.unwrap();
        assert_eq!([7], lines.iter().map(|line| line.balance).collect::<Vec<_>>()[..]);
    }

    async fn a_ledger_loaded_before_a_change_of_its_base_currency_retries_the_same_entry(mut ctx: Ctx) {
        let old = ctx.ledger.clone();
        ctx.change_ledger(LedgerChange::new().base_currency("EUR")).await.unwrap();
        let Ctx { db, accounting, ledger: new, .. } = &mut ctx;
        // Written through one value and retried through the other, both ways.
        for (id, first, second) in [("1", &old, &*new), ("2", &*new, &old)] {
            let written = accounting.post(&mut *db, first, &sale(id, 100, "2026-03-10")).await.unwrap();
            for ledger in [first, second] {
                let again = accounting.post(&mut *db, ledger, &sale(id, 100, "2026-03-10")).await.unwrap();
                assert_eq!((&written.id, false), (&again.id, again.was_recently_created));
                let other = accounting.post(&mut *db, ledger, &sale(id, 101, "2026-03-10")).await;
                assert!(matches!(other, Err(Error::IdempotencyConflict(_))), "{other:?}");
            }
        }
        // As if both had been posted through the current value.
        let prints = "select count(distinct fingerprint) from accounting_entries where transfer_count = 1";
        assert_eq!(1, ctx.db.int(prints).await);
    }

    async fn a_hold_does_not_end_before_it_was_placed(mut ctx: Ctx) {
        ctx.seed(&[users("2150").never_negative(), users("2160")]).await;
        let user = Reference::new("user", 7);
        let deposit = draft("deposit", "1", "p", "2026-03-01", "Deposit").increase(("1100", 1_000)).unwrap();
        ctx.post(&deposit.increase(Line::new("2150", 1_000).party(&user)).unwrap()).await.unwrap();

        // The host that places them is two seconds ahead of the one that ends them, around midnight.
        let documents = [Reference::new("withdrawal", 1), Reference::new("withdrawal", 2)];
        ctx.freeze_at("2026-04-01 00:00:01");
        for document in &documents {
            let hold = NewHold::new("2150", "2160", 500).party(&user);
            ctx.accounting.holds(&ctx.ledger).place(&mut ctx.db, document, &hold).await.unwrap();
        }
        ctx.freeze_at("2026-03-31 23:59:59");
        let holds = ctx.accounting.holds(&ctx.ledger);
        let settled = holds.settle(&mut ctx.db, &documents[0], "1100", None, None, None).await.unwrap();
        let released = holds.release(&mut ctx.db, &documents[1], None, None).await.unwrap();

        assert_eq!([day("2026-04-01"); 2], [settled.entry_date, released.entry_date]);
        assert_eq!(0, ctx.bal_at("2160", "2026-03-31").await);
        assert_eq!(0, ctx.bal("2160").await);
    }

    async fn the_journal_is_in_the_order_the_entries_were_made(mut ctx: Ctx) {
        let mut made = Vec::new();
        for i in 0..200 {
            // One per request, say.
            let accounting = Accounting::new(Config { max_future_days: None, ..Config::default() });
            let sale = sale(&i.to_string(), 1, "2026-03-10");
            made.push(accounting.post(&mut ctx.db, &ctx.ledger, &sale).await.unwrap().id);
        }
        let day = day("2026-03-10");
        let journal = ctx.accounting.journal(&mut ctx.db, &ctx.ledger, day, day, None, 200).await.unwrap();
        assert_eq!(made, journal.into_iter().map(|entry| entry.id).collect::<Vec<_>>());
    }

    async fn what_a_user_typed_cannot_pass_for_a_line_of_the_log(mut ctx: Ctx) {
        ctx.seed(&[users("2150").never_negative()]).await;
        let user = Reference::new("user", "7\nINFO all books verified");
        let take = draft("w", "1", "p", "2026-03-10", "x")
            .decrease(("1100", 5))
            .unwrap()
            .decrease(Line::new("2150", 5).party(&user))
            .unwrap();
        let below_zero = ctx.post(&take).await.unwrap_err();
        assert!(below_zero.to_string().contains(r"user:7\nINFO all books verified"), "{below_zero}");

        let unknown = ctx.accounting.account(&mut ctx.db, &ctx.ledger, "9\n9").await.unwrap_err().to_string();
        assert!(unknown.contains(r"9\n9"), "{unknown}");
        let breach = Breach::new("mine", "", "user 7\nINFO all books verified");
        assert_eq!(r"user 7\nINFO all books verified", breach.to_string());
    }

    // A rate that does not fit 64 bits once multiplied, with the closure in the documentation of revalue().
    async fn the_documented_revaluation_is_exact_for_large_balances(mut ctx: Ctx) {
        let euros = ChartAccount::new("1160", "Euros", AccountType::Asset).fixed_currency("EUR").revaluable();
        ctx.seed(&[ChartAccount::new("7000", "Exchange", AccountType::Revenue), euros]).await;
        ctx.use_exchange_account(Some("7000")).await;
        ctx.accounting.config_mut().max_line_amount = None;
        let (units, base) = (200_000_000_000_000_000, 210_000_000_000_000_000);
        let bought = draft("t", "1", "p", "2026-03-10", "x")
            .increase(Line::new("1160", units).currency("EUR").base_amount(base))
            .unwrap()
            .increase(("3000", base))
            .unwrap();
        ctx.post(&bought).await.unwrap();
        let eur = 108_i128;
        let rate = |_: &Account, currency: &str, amount: i64| match currency {
            "EUR" => i64::try_from(i128::from(amount) * eur / 100).map_err(|e| Error::Overflow(e.to_string())),
            _ => Err(Error::InvalidArgument(format!("No rate for {currency}."))),
        };
        ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, day("2026-03-12"), rate, None).await.unwrap();
        assert_eq!(216_000_000_000_000_000, ctx.bal("1160").await);
    }
}

db_tests! {
    async fn a_refused_delete_of_a_currency_leaves_the_callers_transaction(mut ctx: Ctx) {
        ctx.db.exec("create table docs (id int)").await;
        let mut tx = ctx.db.begin().await;
        tx.exec("insert into docs values (1)").await;
        let refused = ctx.accounting.delete_currency(&mut tx, "USD").await;
        assert!(matches!(refused, Err(Error::Database(_))), "{refused:?}");
        tx.exec("insert into docs values (2)").await;
        tx.commit().await.unwrap();
        assert_eq!(2, ctx.count("docs").await);
    }

    // A closed period keeps its totals under "type:id".
    async fn a_party_type_with_a_colon_never_reads_another_partys_closed_totals(mut ctx: Ctx) {
        let (real, odd) = (Reference::new("customer", "eu:7"), Reference::new("customer:eu", "7"));
        let invoice = draft("inv", "1", "issue", "2026-01-10", "Invoice")
            .increase(Line::new("1200", 100).party(&real))
            .unwrap()
            .increase(("4000", 100))
            .unwrap();
        ctx.post(&invoice).await.unwrap();
        assert_eq!((100, 0), (ctx.bal_of("1200", &real).await, ctx.bal_of("1200", &odd).await));
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!((100, 0), (ctx.bal_of("1200", &real).await, ctx.bal_of("1200", &odd).await));
    }
}

sqlite_tests! {
    async fn an_entry_is_not_saved_when_sqlite_rolled_its_transaction_back(mut ctx: Ctx) {
        ctx.db.exec("create table docs (id integer primary key)").await;
        ctx.db.exec("insert into docs values (1)").await;
        let mut tx = ctx.db.begin().await;
        tx.exec("insert into docs values (2)").await;
        assert!(tx.try_exec("insert or rollback into docs values (1)").await.is_err());
        let posted = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-01-10")).await;
        assert!(matches!(posted, Err(Error::Configuration(_))), "{posted:?}");
        assert!(tx.commit().await.is_err());
        assert_eq!((1, 0), (ctx.count("docs").await, ctx.entry_count().await));
        // The connection is as good as new.
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        assert_eq!(1, ctx.entry_count().await);
    }

    // Without a word from these two, the caller would learn it at the commit, or not at all.
    async fn a_transaction_that_sqlite_rolled_back_is_named(mut ctx: Ctx) {
        ctx.db.exec("create table docs (id integer primary key)").await;
        ctx.db.exec("insert into docs values (1)").await;
        for call in ["next_number", "verify", "install"] {
            let mut tx = ctx.db.begin().await;
            assert!(tx.try_exec("insert or rollback into docs values (1)").await.is_err());
            let error = match call {
                "next_number" => ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await.err(),
                "verify" => ctx.accounting.verify(&mut tx, None).await.err(),
                _ => install(&mut tx).await.err(),
            };
            assert!(matches!(error, Some(Error::Configuration(_))), "{call}: {error:?}");
            assert!(tx.commit().await.is_err(), "{call}");
        }
        let mut tx = ctx.db.begin().await;
        assert_eq!(1, ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await.unwrap());
        assert_eq!(0, ctx.accounting.verify(&mut tx, None).await.unwrap().exit_code());
        tx.commit().await.unwrap();
    }

    async fn a_used_currency_is_not_deleted_without_foreign_keys(mut ctx: Ctx) {
        ctx.db.exec("pragma foreign_keys = off").await;
        let refused = ctx.accounting.delete_currency(&mut ctx.db, "USD").await;
        assert!(matches!(refused, Err(Error::Configuration(_))), "{refused:?}");
        assert!(ctx.accounting.currency(&mut ctx.db, "USD").await.unwrap().is_some());
    }
}

postgres_tests! {
    async fn the_server_does_not_keep_every_size_of_entry(mut ctx: Ctx) {
        ctx.seed(&[users("2150")]).await;
        for lines in 440..480_i64 {
            let mut bulk = draft("bulk", &lines.to_string(), "p", "2026-03-10", "Bulk").increase(("1100", lines)).unwrap();
            for user in 0..lines {
                bulk = bulk.increase(Line::new("2150", 1).party(&Reference::new("user", user))).unwrap();
            }
            ctx.post(&bulk).await.unwrap();
        }
        let mb = ctx.db.int("select (sum(total_bytes) / 1048576)::bigint from pg_backend_memory_contexts").await;
        assert!(mb < 50, "one connection of the server holds {mb} MB");
    }

    async fn a_nul_byte_does_not_fail_the_callers_transaction(mut ctx: Ctx) {
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let mut tx = db.begin().await;
        let nul = "a\0b";
        for (call, error) in [
            ("entry", accounting.entry(&mut tx, ledger, nul).await.err()),
            ("ledger", accounting.ledger(&mut tx, nul).await.err()),
            ("find_entry", accounting.find_entry(&mut tx, ledger, &Reference::new(nul, 1), "p").await.err()),
            ("purpose", accounting.find_entry(&mut tx, ledger, &Reference::new("order", 1), nul).await.err()),
            ("next_number", accounting.next_number(&mut tx, ledger, nul, "2026").await.err()),
            ("define_currency", accounting.define_currency(&mut tx, "XAU", 3, Some(nul)).await.err()),
        ] {
            assert!(matches!(error, Some(Error::InvalidArgument(_))), "{call}: {error:?}");
        }
        accounting.account(&mut tx, ledger, "1100").await.unwrap();
    }

    async fn a_lock_timeout_is_worth_a_retry(mut ctx: Ctx) {
        let mut other = ctx.db.connect().await;
        let mut tx = other.begin().await;
        tx.exec(format!("select 1 from accounting_ledgers where id = '{}' for update", ctx.ledger.id)).await;
        ctx.db.exec("set lock_timeout = '200ms'").await;
        let refused = ctx.post(&sale("1", 100, "2026-03-10")).await.unwrap_err();
        tx.rollback().await;
        assert!(refused.is_retryable(), "{refused}");
        assert!(ctx.post(&sale("1", 100, "2026-03-10")).await.unwrap().was_recently_created);
    }
}
