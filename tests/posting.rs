//! PostingTest of the PHP package. Its test of a group account's balance is in tests/reports.rs.

mod common;

use std::collections::HashMap;

use common::{Ctx, assert_refused, day, db_tests, draft, expense, sale, sqlite_tests};
use general_ledger::{
    AccountChange, AccountType, ChartAccount, Entry, EntryDraft, JalaliMonthlyCalendar, LedgerChange, Line,
    MonthlyCalendar, NewHold, NewLedger, PartyRule, Reference, Result,
};

/// Debit account, credit account and amount of each transfer, sorted.
async fn moves(ctx: &mut Ctx, entry: &Entry) -> Vec<(String, String, i64)> {
    let accounts = ctx.accounting.accounts(&mut ctx.db, &ctx.ledger).await.unwrap();
    let codes: HashMap<_, _> = accounts.into_iter().map(|a| (a.id, a.code)).collect();
    let transfers = ctx.transfers(entry).await;
    let code = |id: &str| codes[id].clone();
    let mut moves: Vec<_> =
        transfers.iter().map(|t| (code(&t.debit_account_id), code(&t.credit_account_id), t.amount)).collect();
    moves.sort();
    moves
}

/// An entry with these lines, all up.
fn up(id: &str, lines: &[(&str, i64)]) -> EntryDraft {
    lines.iter().fold(draft("x", id, "r", "2026-03-10", "bad"), |d, line| d.increase(*line).unwrap())
}

async fn try_seed(ctx: &mut Ctx, account: ChartAccount) -> Result<()> {
    ctx.accounting.seed_chart(&mut ctx.db, &ctx.ledger, &[account]).await
}

fn asset(code: &str) -> ChartAccount {
    ChartAccount::new(code, "x", AccountType::Asset)
}

fn usdt(code: &str, amount: i64, cents: i64) -> Line {
    Line::new(code, amount).currency("USDT").base_amount(cents)
}

/// Groups G1 to G`levels`, each inside the one before, the first in 1000.
async fn seed_groups(ctx: &mut Ctx, levels: usize) {
    let mut chart = Vec::new();
    let mut parent = "1000".to_owned();
    for i in 1..=levels {
        chart.push(asset(&format!("G{i}")).group().parent(&parent));
        parent = format!("G{i}");
    }
    ctx.seed(&chart).await;
}

db_tests! {
    async fn a_sale_with_tax_is_stored_as_balanced_transfers(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        let customer = ctx.customer.clone();
        let invoice = draft("test_invoice", "INV-1", "issue", "2026-03-10", "Invoice INV-1")
            .increase(Line::new("1200", 11_000).party(&customer))
            .and_then(|d| d.increase(("4000", 10_000)))
            .and_then(|d| d.increase(("2300", 1_000)))
            .unwrap();

        let entry = ctx.post(&invoice).await.unwrap();

        assert_eq!(Some("JE-2026-000001"), entry.number.as_deref());
        assert_eq!("issue", entry.purpose);
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap();
        assert_eq!(period.id, entry.period_id);
        assert_eq!(2, entry.transfer_count);
        let expected = [("1200", "2300", 1_000), ("1200", "4000", 10_000)];
        assert_eq!(expected.map(|(d, c, n)| (d.into(), c.into(), n)).to_vec(), moves(&mut ctx, &entry).await);

        assert_eq!(11_000, ctx.bal("1200").await);
        assert_eq!(11_000, ctx.bal_of("1200", &customer).await);
        assert_eq!(10_000, ctx.bal("4000").await);
        let trial_balance = ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap();
        assert!(trial_balance.is_balanced().unwrap());
        assert!(ctx.breaches().await.is_empty());
    }

    async fn preview_shows_debits_and_credits_without_writing(mut ctx: Ctx) {
        let preview = ctx.preview(&expense("E1", 300, "2026-03-10")).await.unwrap();

        assert_eq!(vec!["Dr 5000 300 USD (base 300)", "Cr 1100 300 USD (base 300)"], preview.journal());
        assert_eq!(1, preview.transfers.len());
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn an_unbalanced_entry_is_refused_with_its_journal(mut ctx: Ctx) {
        assert_refused!(ctx.post(&up("1", &[("1100", 100), ("4000", 99)])).await, InvalidEntry, "Dr 1100 100 USD");
    }

    async fn a_full_swap_is_caught_when_one_side_is_wrong(mut ctx: Ctx) {
        // "A sale decreases cash" + "increases sales": does not balance.
        let swapped = draft("x", "1", "r", "2026-03-10", "bad")
            .decrease(("1100", 100))
            .and_then(|d| d.increase(("4000", 100)))
            .unwrap();
        assert_refused!(ctx.post(&swapped).await, InvalidEntry);
    }

    async fn a_single_line_entry_is_refused(mut ctx: Ctx) {
        assert_refused!(ctx.post(&up("1", &[("1100", 100)])).await, InvalidEntry);
    }

    async fn unknown_and_group_accounts_are_refused(mut ctx: Ctx) {
        for (code, reason) in [("9999", "Unknown account"), ("1000", "group account")] {
            assert_refused!(ctx.post(&up(code, &[(code, 100), ("4000", 100)])).await, InvalidEntry, reason);
        }
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn party_rules(mut ctx: Ctx) {
        // Required: a receivable needs a party.
        assert_refused!(ctx.post(&up("1", &[("1200", 100), ("4000", 100)])).await, InvalidEntry, "needs a party");
        // None: a stray party on sales is refused.
        let stray = up("2", &[("1100", 100)]).increase(Line::new("4000", 100).party(&ctx.customer)).unwrap();
        assert_refused!(ctx.post(&stray).await, InvalidEntry, "takes no party");
    }

    async fn an_account_cannot_go_up_and_down_in_one_entry(mut ctx: Ctx) {
        let both = up("1", &[("1100", 100), ("4000", 60)]).decrease(("1100", 40)).unwrap();
        assert_refused!(ctx.post(&both).await, InvalidEntry);
    }

    async fn an_archived_account_is_refused(mut ctx: Ctx) {
        ctx.change_account("5000", AccountChange::new().archived(true)).await.unwrap();
        assert_refused!(ctx.post(&expense("E1", 100, "2026-03-10")).await, InvalidEntry, "archived");
    }

    async fn guards_on_amounts_and_dates(mut ctx: Ctx) {
        ctx.accounting.config_mut().max_line_amount = Some(1_000);
        assert_refused!(ctx.post(&sale("S1", 1_001, "2026-03-10")).await, InvalidEntry, "exceeds");
        assert_refused!(ctx.post(&sale("S2", 100, "2026-05-01")).await, InvalidEntry, "days ahead");
        ctx.start_books_on("2026-03-01").await;
        assert_refused!(ctx.post(&sale("S3", 100, "2026-02-28")).await, PeriodClosed);
    }

    async fn a_failed_post_leaves_nothing_behind(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        assert_refused!(ctx.post(&up("1", &[("1100", 100), ("9999", 100)])).await, InvalidEntry);

        assert_eq!(0, ctx.entry_count().await);
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_eq!("JE-2026-000001", ctx.db.value("select number from accounting_entries").await);
    }

    async fn ledgers_are_isolated(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;

        ctx.post(&sale("S1", 500, "2026-03-10")).await.unwrap();
        ctx.accounting.post(&mut ctx.db, &other, &sale("S1", 700, "2026-03-10")).await.unwrap();

        assert_eq!(500, ctx.bal("1100").await);
        let theirs = ctx.accounting.account(&mut ctx.db, &other, "1100").await.unwrap();
        assert_eq!(700, ctx.accounting.base_balance(&mut ctx.db, &theirs, None, None).await.unwrap());
        assert_eq!(2, ctx.entry_count().await);
    }

    async fn a_ledger_with_entries_keeps_its_identity(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_refused!(ctx.change_ledger(LedgerChange::new().timezone("Asia/Tehran")).await, ImmutableRecord);
    }

    async fn account_parent_rules(mut ctx: Ctx) {
        let of_a_postable = asset("1300").parent("1100");
        assert_refused!(try_seed(&mut ctx, of_a_postable).await, InvalidArgument, "must be a group account");
        let of_another_type = ChartAccount::new("2900", "x", AccountType::Liability).parent("1000");
        assert_refused!(try_seed(&mut ctx, of_another_type).await, InvalidArgument, "same type");
        assert_eq!(0, ctx.db.int("select count(*) from accounting_accounts where code in ('1300', '2900')").await);
    }

    async fn a_contra_account_increases_on_the_opposite_side(mut ctx: Ctx) {
        ctx.seed(&[ChartAccount::new("4100", "Sales returns", AccountType::Revenue).contra()]).await;
        ctx.post(&sale("S1", 1_000, "2026-03-10")).await.unwrap();
        let refund = draft("ret", "1", "refund", "2026-03-11", "Return")
            .increase(("4100", 200))
            .and_then(|d| d.decrease(("1100", 200)))
            .unwrap();
        ctx.post(&refund).await.unwrap();

        assert_eq!(200, ctx.bal("4100").await);
        assert_eq!(800, ctx.bal("1100").await);
        let (from, to) = (day("2026-03-01"), day("2026-03-31"));
        let income = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();
        assert_eq!(800, income.net_income().unwrap());
    }

    async fn prepare_periods_creates_rows_ahead(mut ctx: Ctx) {
        let (from, to) = (day("2026-03-01"), day("2026-06-30"));
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();

        let periods = ctx.accounting.periods(&mut ctx.db, &ctx.ledger).await.unwrap();
        let keys: Vec<_> = periods.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(vec!["2026-03", "2026-04", "2026-05", "2026-06"], keys);
    }

    async fn entry_rows_are_written_once(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_eq!(1, ctx.count("accounting_transfers").await);
    }

    async fn a_parent_with_children_stays_a_group(mut ctx: Ctx) {
        assert_refused!(ctx.change_account("1000", AccountChange::new().postable(true)).await, ImmutableRecord);
    }

    async fn only_assets_and_liabilities_are_revaluable(mut ctx: Ctx) {
        let revenue = ChartAccount::new("4500", "x", AccountType::Revenue).revaluable();
        assert_refused!(try_seed(&mut ctx, revenue).await, InvalidArgument);
    }

    async fn a_ledger_needs_a_saved_owner_and_a_real_start_date(mut ctx: Ctx) {
        let new = |start: &str| NewLedger::new("x", "USD", day(start), "UTC");
        let unsaved = new("2026-01-01").owner(&Reference::new("customer", ""));
        assert_refused!(ctx.accounting.create_ledger(&mut ctx.db, &unsaved).await, InvalidArgument);
        // The one kind of date the type holds that is not one of the books'.
        assert_refused!(ctx.accounting.create_ledger(&mut ctx.db, &new("0000-12-31")).await, InvalidArgument);
        assert_eq!(1, ctx.count("accounting_ledgers").await);
    }

    async fn an_unknown_currency_is_refused_on_read(mut ctx: Ctx) {
        let cash = ctx.account("1100").await;
        let balance = ctx.accounting.balance(&mut ctx.db, &cash, None, None, Some("usd")).await;
        assert_refused!(balance, InvalidArgument);
        let balance = ctx.accounting.balance(&mut ctx.db, &cash, None, None, Some("XYZ")).await;
        assert_refused!(balance, InvalidEntry);
    }

    async fn preview_refuses_what_post_refuses_in_the_draft(mut ctx: Ctx) {
        for refused in [
            up("1", &[("1100", 100), ("4000", 90)]),
            sale("2", 100, "2026-09-10"), // too far ahead
            up("3", &[("1200", 100), ("4000", 100)]),
        ] {
            assert_refused!(ctx.preview(&refused).await, InvalidEntry);
            assert_refused!(ctx.post(&refused).await, InvalidEntry);
        }
    }

    async fn setup_arguments_are_refused_as_invalid_arguments(mut ctx: Ctx) {
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let twice = [
            ChartAccount::new("1300", "Bank", AccountType::Asset),
            ChartAccount::new("1300", "Cash", AccountType::Liability),
        ];
        assert_refused!(accounting.seed_chart(&mut *db, ledger, &twice).await, InvalidArgument);
        assert_refused!(accounting.seed_chart(&mut *db, ledger, &[asset(&"9".repeat(33))]).await, InvalidArgument);
        let mut tx = db.begin().await;
        assert_refused!(accounting.next_number(&mut tx, ledger, "INV", &"9".repeat(40)).await, InvalidArgument);
        tx.rollback().await;
        assert_eq!(0, ctx.db.int("select count(*) from accounting_accounts where code = '1300'").await);
    }

    async fn a_deep_chart_is_not_reported_as_a_cycle(mut ctx: Ctx) {
        seed_groups(&mut ctx, 64).await;
        let too_deep = asset("G65").group().parent("G64");
        assert_refused!(try_seed(&mut ctx, too_deep).await, InvalidArgument, "at most 64 levels deep");
    }

    async fn a_purge_erases_every_kind_of_row_and_a_recreated_ledger_starts_clean(mut ctx: Ctx) {
        use AccountType::*;
        let chart = [
            ChartAccount::new("1100", "Cash", Asset),
            ChartAccount::new("1150", "USDT wallet", Asset).fixed_currency("USDT").revaluable(),
            ChartAccount::new("2150", "User balances", Liability)
                .fixed_currency("USDT")
                .parties(PartyRule::Required)
                .never_negative(),
            ChartAccount::new("2160", "Pending", Liability).fixed_currency("USDT").parties(PartyRule::Required),
            ChartAccount::new("4000", "Sales", Revenue),
            ChartAccount::new("7900", "Exchange", Revenue),
        ];
        let customer = ctx.customer.clone();
        let Ctx { db, accounting, .. } = &mut ctx;
        let new = NewLedger::new("Tenant", "USD", day("2026-01-01"), "UTC").exchange_account("7900");
        let ledger = accounting.create_ledger(&mut *db, &new).await.unwrap();
        accounting.seed_chart(&mut *db, &ledger, &chart).await.unwrap();
        accounting.post(&mut *db, &ledger, &sale("S1", 100, "2026-01-10")).await.unwrap();
        accounting.hard_close_period(&mut *db, &ledger, "2026-01", None).await.unwrap();
        let deposit = draft("dep", "1", "deposit", "2026-03-10", "Deposit")
            .increase(usdt("1150", 100, 100))
            .and_then(|d| d.increase(usdt("2150", 100, 100).party(&customer)))
            .unwrap();
        accounting.post(&mut *db, &ledger, &deposit).await.unwrap();
        let hold = NewHold::new("2150", "2160", 40).party(&customer).currency("USDT").base_amount(40);
        accounting.holds(&ledger).place(&mut *db, &Reference::new("invoice", 1), &hold).await.unwrap();
        let doubled = accounting.revalue(&mut *db, &ledger, day("2026-03-14"), |_, _, units| Ok(units * 2), None).await;
        assert!(doubled.unwrap().is_some());
        let mut tx = db.begin().await;
        accounting.next_number(&mut tx, &ledger, "INV", "2026").await.unwrap();
        tx.commit().await.unwrap();
        let duplicate = accounting.post(&mut *db, &ledger, &sale("S2", 5, "2026-03-10")).await.unwrap();
        accounting.reverse(&mut *db, &ledger, &duplicate, "duplicate", None, None).await.unwrap();

        let id = &ledger.id;
        let accounts = db.column(format!("select id from accounting_accounts where ledger_id = '{id}'")).await.join("','");
        let periods = db.column(format!("select id from accounting_periods where ledger_id = '{id}'")).await.join("','");
        let locks = format!("select count(*) from accounting_balance_locks where account_id in ('{accounts}')");
        let certificates = format!("select count(*) from accounting_period_balances where period_id in ('{periods}')");
        let tables = ["entries", "transfers", "periods", "accounts", "sequences"]
            .map(|t| format!("select count(*) from accounting_{t} where ledger_id = '{id}'"));
        assert_eq!(1, db.int(locks.as_str()).await);
        for rows in tables.iter().chain([&certificates]) {
            assert!(db.int(rows.as_str()).await > 0, "nothing to erase: {rows}");
        }

        accounting.purge_ledger(&mut *db, &ledger).await.unwrap();

        for rows in tables.iter().chain([&locks, &certificates]) {
            assert_eq!(0, db.int(rows.as_str()).await, "{rows}");
        }
        assert_eq!(None, accounting.ledger(&mut *db, id).await.unwrap());

        let new = NewLedger::new("Tenant", "USD", day("2026-01-01"), "UTC");
        let again = accounting.create_ledger(&mut *db, &new).await.unwrap();
        accounting.seed_chart(&mut *db, &again, &chart).await.unwrap();
        let cash = accounting.account(&mut *db, &again, "1100").await.unwrap();
        assert_eq!(0, accounting.base_balance(&mut *db, &cash, None, None).await.unwrap());
        let mut tx = db.begin().await;
        assert_eq!(1, accounting.next_number(&mut tx, &again, "INV", "2026").await.unwrap());
        tx.commit().await.unwrap();
        assert!(ctx.breaches().await.is_empty());
    }

    async fn a_ledger_purged_already_is_refused(mut ctx: Ctx) {
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();
        assert_refused!(ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await, LedgerNotFound);
    }

    async fn an_unknown_fixed_currency_in_a_chart_is_an_invalid_entry(mut ctx: Ctx) {
        let bank = asset("1101").fixed_currency("XYZ");
        assert_refused!(try_seed(&mut ctx, bank).await, InvalidEntry, "Unknown currency XYZ");
    }

    async fn a_moved_subtree_counts_toward_the_depth_limit(mut ctx: Ctx) {
        seed_groups(&mut ctx, 59).await;
        ctx.seed(&[asset("X0").group()]).await;
        for i in 1..=10 {
            ctx.seed(&[asset(&format!("X{i}")).group().parent(format!("X{}", i - 1))]).await;
        }

        // Under G59, X0 would have 60 ancestors and X10 70.
        let g59 = ctx.account("G59").await;
        let moved = ctx.change_account("X0", AccountChange::new().parent(Some(&g59))).await;
        assert_refused!(moved, InvalidArgument, "at most 64 levels deep");
        assert_eq!(None, ctx.account("X0").await.parent_id);
    }

    async fn each_ledger_keeps_the_settings_it_was_created_with(mut ctx: Ctx) {
        let march = day("2026-03-10");
        let new = NewLedger::new("July books", "USD", day("2026-01-01"), "UTC");
        let july = new.clone().fiscal_year_start_month(7).exchange_account("7900");
        let july = ctx.accounting.create_ledger(&mut ctx.db, &july).await.unwrap();
        assert_eq!("2026-03", ctx.accounting.period_key(&july, march).unwrap());
        ctx.accounting.prepare_periods(&mut ctx.db, &july, march, march).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &july, "2026-03").await.unwrap().unwrap();
        assert_eq!("2025", period.fiscal_year);
        assert_eq!(Some("7900"), july.exchange_account.as_deref());

        // A later change of the settings touches no existing ledger.
        ctx.accounting.config_mut().fiscal_year_start_month = 4;
        ctx.accounting.config_mut().exchange_account = Some("7950".into());
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap();
        assert_eq!("2026", period.fiscal_year);
        let stored = ctx.accounting.ledger(&mut ctx.db, &ctx.ledger.id).await.unwrap().unwrap();
        assert_eq!(None, stored.exchange_account);
        let later = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        assert_eq!((4, Some("7950")), (later.fiscal_year_start_month, later.exchange_account.as_deref()));
    }

    async fn a_ledgers_settings_change_only_until_they_are_used(mut ctx: Ctx) {
        ctx.use_exchange_account(Some("7900")).await;
        ctx.use_exchange_account(Some("7950")).await; // nothing used it yet
        ctx.change_ledger(LedgerChange::new().fiscal_year_start_month(4)).await.unwrap(); // no period yet
        ctx.change_ledger(LedgerChange::new().fiscal_year_start_month(1)).await.unwrap();
        ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();

        // The books start moves earlier, and later up to the first entry.
        ctx.start_books_on("2025-01-01").await;
        ctx.start_books_on("2026-02-01").await;
        for change in [
            LedgerChange::new().starts_on(day("2026-03-11")), // past an entry
            LedgerChange::new().fiscal_year_start_month(4),
            LedgerChange::new().calendar(JalaliMonthlyCalendar::NAME),
            LedgerChange::new().timezone("Asia/Tehran"),
        ] {
            assert_refused!(ctx.change_ledger(change).await, ImmutableRecord);
        }

        ctx.seed(&[
            ChartAccount::new("1150", "USDT wallet", AccountType::Asset).fixed_currency("USDT"),
            ChartAccount::new("7950", "Exchange", AccountType::Revenue),
        ])
        .await;
        ctx.post(&buy_usdt()).await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();
        let changed = ctx.change_ledger(LedgerChange::new().exchange_account(Some("7900"))).await;
        assert_refused!(changed, ImmutableRecord);
        // After a hard close.
        let changed = ctx.change_ledger(LedgerChange::new().starts_on(day("2025-01-01"))).await;
        assert_refused!(changed, ImmutableRecord);

        let nowhere = NewLedger::new("Bad", "USD", day("2026-01-01"), "Mars/Base");
        assert_refused!(ctx.accounting.create_ledger(&mut ctx.db, &nowhere).await, InvalidArgument);
    }

    /// Not in the PHP tests: Eloquent sends no update for a model without a changed column.
    async fn a_change_to_what_is_stored_already_writes_nothing(mut ctx: Ctx) {
        let meta = |note: serde_json::Value| AccountChange::new().meta(Some(serde_json::json!({"rate": note})));
        ctx.change_account("1100", AccountChange::new().archived(true)).await.unwrap();
        let account = ctx.change_account("1100", meta(1.into())).await.unwrap();
        let ledger = ctx.ledger.clone();
        ctx.freeze_at("2026-03-16 10:00:00");

        let same = AccountChange::new().name("Cash").parties(PartyRule::None).never_negative(false).archived(true);
        for change in [AccountChange::new(), same, meta(1.into()), meta(1.0.into())] {
            assert_eq!(account, ctx.change_account("1100", change).await.unwrap());
        }
        let same = LedgerChange::new().name("Test books").calendar(MonthlyCalendar::NAME).timezone("UTC");
        for change in [LedgerChange::new(), same] {
            ctx.change_ledger(change).await.unwrap();
            assert_eq!(ledger, ctx.ledger);
        }

        let now = Some(common::utc("2026-03-16 10:00:00"));
        assert_eq!(now, ctx.change_account("1100", AccountChange::new().name("Till")).await.unwrap().updated_at);
        ctx.change_ledger(LedgerChange::new().name("Books")).await.unwrap();
        assert_eq!(now, ctx.ledger.updated_at);
    }

    async fn the_exchange_account_cannot_be_frozen_one_way(mut ctx: Ctx) {
        ctx.seed(&[
            ChartAccount::new("1150", "USDT wallet", AccountType::Asset).fixed_currency("USDT"),
            ChartAccount::new("7900", "Exchange", AccountType::Revenue),
            ChartAccount::new("7950", "Old income", AccountType::Revenue),
        ])
        .await;
        ctx.post(&up("income", &[("1100", 100), ("7950", 100)])).await.unwrap();

        // An account with ordinary rows would read as written directly.
        let changed = ctx.change_ledger(LedgerChange::new().exchange_account(Some("7950"))).await;
        assert_refused!(changed, ImmutableRecord, "only an unused account");

        ctx.use_exchange_account(Some("7900")).await;
        ctx.post(&buy_usdt()).await.unwrap();

        // never_negative could never be turned off again, and the exchange account never changed: no exchange would post.
        let frozen = ctx.change_account("7900", AccountChange::new().never_negative(true)).await;
        assert_refused!(frozen, ImmutableRecord, "exchange account");
    }

    async fn seed_chart_refuses_a_typo_and_an_account_whose_rules_differ(mut ctx: Ctx) {
        let cash = ChartAccount::new("1100", "Cash", AccountType::Asset);
        assert_refused!(try_seed(&mut ctx, cash.never_negative()).await, InvalidArgument);
        let sales = ChartAccount::new("4000", "Sales", AccountType::Expense);
        assert_refused!(try_seed(&mut ctx, sales).await, InvalidArgument);
        // Name, parent and revaluable are not compared: the seed stays re-runnable.
        ctx.seed(&[ChartAccount::new("1100", "Petty cash", AccountType::Asset)]).await;
        assert_eq!("Cash", ctx.account("1100").await.name);
    }

    async fn ids_are_lower_case_and_dates_serialize_as_accounting_dates(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap();

        for id in [&entry.id, &period.id, &ctx.ledger.id] {
            assert_eq!(id.to_lowercase(), *id);
        }
        assert_eq!("2026-03-10", entry.entry_date.to_string());
        assert_eq!("2026-03-10", ctx.transfers(&entry).await[0].entry_date.to_string());
        assert_eq!("2026-03-01 2026-04-01", format!("{} {}", period.starts_on, period.ends_before));
        assert_eq!("2026-01-01", ctx.ledger.starts_on.to_string());
        if !ctx.is_postgres() {
            // Microseconds, as the PostgreSQL triggers stamp them.
            assert_eq!("2026-03-15 10:00:00.000000", ctx.db.value("select created_at from accounting_entries").await);
        }
    }

    async fn a_partly_published_config_keeps_the_defaults_it_leaves_out(mut ctx: Ctx) {
        // Setting one guard must not switch the other off.
        ctx.accounting.config_mut().max_line_amount = Some(1_000_000);
        assert_refused!(ctx.post(&sale("S1", 100, "2026-05-10")).await, InvalidEntry, "days ahead");
    }
}

fn buy_usdt() -> EntryDraft {
    draft("fx", "1", "buy", "2026-03-10", "Buy USDT")
        .increase(usdt("1150", 1_000_000, 100))
        .and_then(|d| d.decrease(("1100", 100)))
        .unwrap()
}

sqlite_tests! {
    async fn sqlite_posts_only_with_foreign_keys_enforced(mut ctx: Ctx) {
        // Off, the composite keys would let a transfer name another ledger's account or period.
        ctx.db.exec("pragma foreign_keys = off").await;
        let posted = ctx.post(&sale("S1", 10_000, "2026-03-10")).await;
        ctx.db.exec("pragma foreign_keys = on").await;
        assert_refused!(posted, Configuration, "foreign_keys");
        assert_eq!(0, ctx.entry_count().await);
    }
}

#[test]
fn a_party_type_with_a_colon_is_refused() {
    let line = Line::new("1200", 5).party(&Reference::new("crm:customer", 1));
    assert_refused!(draft("x", "1", "r", "2026-03-10", "x").increase(line), InvalidArgument);
}

#[test]
fn amounts_are_positive() {
    for amount in [-5, 0, i64::MIN] {
        assert_refused!(draft("x", "1", "r", "2026-03-10", "bad").increase(("1100", amount)), InvalidArgument);
    }
}

#[test]
fn year_zero_is_not_a_date() {
    let built = EntryDraft::new(&Reference::new("x", 1), "r", day("0000-01-01"), "x");
    assert_refused!(built, InvalidArgument);
}
