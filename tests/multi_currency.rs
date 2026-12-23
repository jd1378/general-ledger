//! Port of tests/Feature/MultiCurrencyTest.php, without its tests of balances() and of statements (tests/reports.rs).
//!
//! Base currency USD (2 decimals). Wallets in USDT (6 decimals). 1 USDT = 100 cents unless a test says otherwise.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft};
use futures_util::TryStreamExt as _;
use general_ledger::{
    Account, AccountChange, AccountType, Balance, ChartAccount, Entry, EntryDraft, Line, PartyRule, Reference, Result,
    StatementOptions,
};

/// What PHP sets up for every test of the file.
async fn seed_wallets(ctx: &mut Ctx) {
    ctx.use_exchange_account(Some("7900")).await;
    ctx.seed(&[
        ChartAccount::new("1150", "USDT hot wallet", AccountType::Asset).fixed_currency("USDT").revaluable(),
        ChartAccount::new("1250", "USDT receivables", AccountType::Asset)
            .fixed_currency("USDT")
            .parties(PartyRule::Required),
        ChartAccount::new("2150", "User USDT balances", AccountType::Liability)
            .fixed_currency("USDT")
            .parties(PartyRule::Required)
            .revaluable(),
        ChartAccount::new("7900", "Exchange gains and losses", AccountType::Revenue),
    ])
    .await;
}

/// `amount` of `currency`, worth `cents` in the base currency.
fn foreign(code: &str, amount: i64, currency: &str, cents: i64) -> Line {
    Line::new(code, amount).currency(currency).base_amount(cents)
}

fn usdt(code: &str, amount: i64, cents: i64) -> Line {
    foreign(code, amount, "USDT", cents)
}

fn user() -> Reference {
    Reference::new("customer", 1)
}

fn deposit(id: &str, amount: i64, cents: i64, date: &str) -> EntryDraft {
    draft("dep", id, "deposit", date, "Deposit")
        .increase(usdt("1150", amount, cents))
        .and_then(|d| d.increase(usdt("2150", amount, cents).party(&user())))
        .unwrap()
}

fn buy_usdt(id: &str, amount: i64, cents: i64, date: &str) -> EntryDraft {
    draft("swap", id, "convert", date, "Buy USDT")
        .increase(usdt("1150", amount, cents))
        .and_then(|d| d.decrease(("1100", cents)))
        .unwrap()
}

/// An account's balance in `currency` (default: its own), of one party or of all.
async fn balance(
    ctx: &mut Ctx,
    code: &str,
    as_of: Option<&str>,
    party: Option<&Reference>,
    currency: Option<&str>,
) -> Balance {
    let account = ctx.account(code).await;
    ctx.accounting.balance(&mut ctx.db, &account, as_of.map(day), party, currency).await.unwrap()
}

async fn revalue(
    ctx: &mut Ctx,
    date: &str,
    rate: impl FnMut(&Account, &str, i64) -> Result<i64>,
) -> Result<Option<Entry>> {
    ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, day(date), rate, None).await
}

/// The rate: `cents` for 1 USDT.
fn at(cents: i64) -> impl FnMut(&Account, &str, i64) -> Result<i64> {
    move |_, _, units| Ok(units * cents / 1_000_000)
}

/// Sells 100 USDT, booked out of `wallet` at `carried`, for 11,000.
fn sell(id: &str, wallet: &str, carried: i64) -> Result<EntryDraft> {
    draft("sell", id, "convert", "2026-03-12", "Sell USDT")
        .decrease(usdt(wallet, 100_000_000, carried))?
        .increase(("1100", 11_000))
}

db_tests! {
    async fn a_single_currency_entry_needs_no_exchange_rows(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let entry = ctx.post(&deposit("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        assert_eq!(1, entry.transfer_count);
        let found = balance(&mut ctx, "2150", None, Some(&user()), None).await;
        assert_eq!(("USDT", 100_000_000, 10_000), (found.currency.as_str(), found.amount, found.base_amount));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn an_exchange_goes_through_the_exchange_account(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let entry = ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        assert_eq!(2, entry.transfer_count);
        let accounts = ctx.accounting.accounts(&mut ctx.db, &ctx.ledger).await.unwrap();
        let code = |id: &str| accounts.iter().find(|a| a.id == id).unwrap().code.clone();
        let mut transfers: Vec<_> = ctx
            .transfers(&entry)
            .await
            .into_iter()
            .map(|t| {
                let (debit, credit) = (code(&t.debit_account_id), code(&t.credit_account_id));
                (debit, credit, t.currency, t.amount, t.base_amount, t.kind.as_str())
            })
            .collect();
        transfers.sort();
        assert_eq!(
            vec![
                ("1150".into(), "7900".into(), "USDT".into(), 100_000_000, 10_000, "exchange"),
                ("7900".into(), "1100".into(), "USD".into(), 10_000, 10_000, "exchange"),
            ],
            transfers
        );
        assert_eq!(0, ctx.bal("7900").await); // a fair exchange is no result
        assert_eq!(100_000_000, ctx.units("7900", "USDT").await); // open position
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn conversion_rounding_of_one_per_line_lands_on_the_exchange_account(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let split = draft("split", "1", "r", "2026-03-10", "split")
            .increase(usdt("1150", 3_000_000, 301))
            .and_then(|d| d.increase(usdt("2150", 1_000_000, 100).party(&user())))
            .and_then(|d| d.increase(usdt("2150", 2_000_000, 200).party(&user())))
            .unwrap();
        let entry = ctx.post(&split).await.unwrap();

        assert_eq!(3, entry.transfer_count);
        assert_eq!(1, ctx.bal("7900").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn typos_are_refused_not_booked_as_exchange_results(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let t = |id: &str| draft("t", id, "r", "2026-03-10", "x");
        for typo in [
            // Value off by far more than rounding, no exchange.
            t("1")
                .increase(usdt("1150", 3_000_000, 3_000))
                .and_then(|d| d.increase(usdt("2150", 3_000_000, 300).party(&user()))),
            // An exchange whose base amount was mistyped.
            t("2").increase(usdt("1150", 100_000_000, 100_000)).and_then(|d| d.decrease(("1100", 10_000))),
            // Units moving in one currency only.
            t("3")
                .increase(usdt("1150", 100_000_000, 10_000))
                .and_then(|d| d.increase(usdt("2150", 90_000_000, 10_000).party(&user()))),
        ] {
            assert_refused!(ctx.post(&typo.unwrap()).await, InvalidEntry);
        }
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn a_realized_difference_at_settlement_is_explicit(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let invoice = draft("inv", "1", "issue", "2026-03-01", "Invoice")
            .increase(usdt("1250", 100_000_000, 10_000).party(&user()))
            .and_then(|d| d.increase(("4000", 10_000)));
        ctx.post(&invoice.unwrap()).await.unwrap();
        let payment = draft("inv", "1", "payment", "2026-03-10", "Payment")
            .increase(usdt("1150", 100_000_000, 11_000))
            .and_then(|d| d.decrease(usdt("1250", 100_000_000, 10_000).party(&user())))
            .and_then(|d| d.exchange_gain("USDT", 1_000));
        ctx.post(&payment.unwrap()).await.unwrap();

        assert_eq!(0, ctx.bal_of("1250", &user()).await);
        assert_eq!(1_000, ctx.bal("7900").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn account_and_currency_rules(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let x = |id: &str| draft("x", id, "r", "2026-03-10", "x");
        for (refused, message) in [
            (x("1").increase(("7900", 100)).and_then(|d| d.increase(("1100", 100))), "7900"),
            (x("2").increase(("1150", 300)).and_then(|d| d.decrease(("1100", 300))), "1150"),
            (
                x("3")
                    .increase(foreign("1100", 300, "XYZ", 300))
                    .and_then(|d| d.increase(foreign("4000", 300, "XYZ", 300))),
                "XYZ",
            ),
            (
                // A foreign line needs its base amount.
                x("4")
                    .increase(Line::new("1150", 3_000_000).currency("USDT"))
                    .and_then(|d| d.increase(usdt("2150", 3_000_000, 300).party(&user()))),
                "base amount",
            ),
        ] {
            assert_refused!(ctx.post(&refused.unwrap()).await, InvalidEntry, message);
        }
        ctx.use_exchange_account(Some("1150")).await;
        let bought = ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await;
        assert_refused!(bought, InvalidEntry, "xchange account");
    }

    async fn a_revaluable_exchange_account_is_refused(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        // An asset-type exchange account (revenue cannot be revaluable at all).
        ctx.seed(&[ChartAccount::new("7950", "Currency position", AccountType::Asset).revaluable()]).await;
        ctx.use_exchange_account(Some("7950")).await;

        let bought = ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await;
        assert_refused!(bought, InvalidEntry, "xchange account");
    }

    async fn the_exchange_account_code_matches_byte_for_byte(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        // A lookup that ignored case or trailing spaces would use 7900 as the exchange account while the direct-write
        // guard compares "7900 ".
        ctx.seed(&[ChartAccount::new("FXR", "Exchange result", AccountType::Revenue)]).await;
        for code in ["7900 ", "fxr"] {
            ctx.use_exchange_account(Some(code)).await;
            let bought = ctx.post(&buy_usdt(code, 100_000_000, 10_000, "2026-03-10")).await;
            assert_refused!(bought, InvalidEntry, "must exist in this ledger");
        }
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn mixed_currencies_need_an_exchange_account(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.use_exchange_account(None).await;

        assert_refused!(ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await, InvalidEntry);
    }

    async fn a_reversal_of_an_exchange_mirrors_both_amounts(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let entry = ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        ctx.reverse(&entry, "wrong wallet").await.unwrap();

        assert_eq!(0, ctx.units("1150", "USDT").await);
        assert_eq!(0, ctx.units("7900", "USDT").await);
        assert_eq!((0, 0), (ctx.bal("1150").await, ctx.bal("1100").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn closed_periods_roll_forward_foreign_and_party_balances(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&deposit("1", 7_000_000, 700, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        ctx.post(&deposit("2", 1_000_000, 100, "2026-03-10")).await.unwrap();

        assert_eq!(8_000_000, balance(&mut ctx, "1150", None, None, None).await.amount);
        assert_eq!(7_000_000, balance(&mut ctx, "1150", Some("2026-02-01"), None, None).await.amount);
        assert_eq!(8_000_000, balance(&mut ctx, "2150", None, Some(&user()), None).await.amount);
        let (wallet, march) = (ctx.account("1150").await, (day("2026-03-01"), day("2026-03-31")));
        let options = StatementOptions { currency: Some("USDT".into()), ..Default::default() };
        let statement = ctx.accounting.statement(&mut ctx.db, &wallet, march.0, march.1, options).await.unwrap();
        let first = std::pin::pin!(statement.lines(&mut ctx.db)).try_next().await.unwrap().unwrap();
        assert_eq!(8_000_000, first.balance);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn sums_past_64_bits_are_refused_not_crashed(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.accounting.config_mut().max_line_amount = None; // reach the sums, not the typo guard
        let x = |id: &str| draft("x", id, "r", "2026-03-10", "x");
        for overflowing in [
            // The exchange-account lines merge past i64::MAX.
            x("1")
                .decrease(usdt("1100", 100, i64::MAX))
                .and_then(|d| d.increase(usdt("5000", 100, 0)))
                .and_then(|d| d.exchange_loss("USDT", i64::MAX))
                .and_then(|d| d.exchange_loss("USDT", 1)),
            // A currency nets to exactly i64::MIN, whose negation does not fit.
            x("2")
                .decrease(usdt("1100", i64::MAX, i64::MAX))
                .and_then(|d| d.increase(usdt("4000", 1, 1)))
                .and_then(|d| d.increase(foreign("5000", i64::MAX, "EUR", i64::MAX)))
                .and_then(|d| d.increase(("5000", 1))),
        ] {
            assert_refused!(ctx.preview(&overflowing.unwrap()).await, InvalidEntry, "overflow");
        }
    }

    async fn base_reads_do_not_add_up_units_of_different_currencies(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.start_books_on("2026-02-01").await;
        // Each currency's units fit 64 bits; their meaningless sum does not.
        for (i, currency) in ["USDT", "EUR"].into_iter().enumerate() {
            for (j, date) in ["2026-02-10", "2026-03-10"].into_iter().enumerate() {
                let line = |code: &str| foreign(code, 3_000_000_000_000_000_000, currency, 100);
                let big = draft("big", &format!("{i}{j}"), "sale", date, "Big sale")
                    .increase(line("1100"))
                    .and_then(|d| d.increase(line("4000")));
                ctx.post(&big.unwrap()).await.unwrap();
            }
        }
        ctx.hard_close("2026-02").await.unwrap();

        assert_eq!(400, ctx.bal("1100").await);
        let trial = ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap();
        assert_eq!(400, trial.rows.iter().find(|row| row.code == "1100").unwrap().debit());
        assert_eq!(6_000_000_000_000_000_000, ctx.units("1100", "EUR").await);
    }

    async fn an_exchange_result_the_lines_do_not_carry_is_refused(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        type Declare = fn(EntryDraft) -> Result<EntryDraft>;
        let results: [(&str, Declare); 2] =
            [("gain", |d| d.exchange_gain("USDT", 1)), ("loss", |d| d.exchange_loss("USDT", 1))];
        for (what, declare) in results {
            let t = |n: u8| draft("t", &format!("{what}-{n}"), "p", "2026-03-10", "x");
            for dropped in [
                // No USDT moves at all: the result would earn its own rounding slack.
                t(1).increase(("1100", 1_000)).and_then(|d| d.increase(("4000", 1_000))),
                // USDT moves but its base amounts balance: a rounding row would cancel the result.
                t(2).increase(usdt("1150", 100, 300)).and_then(|d| d.increase(usdt("2150", 100, 300).party(&user()))),
            ] {
                assert_refused!(ctx.post(&dropped.and_then(declare).unwrap()).await, InvalidEntry);
            }
        }
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn a_result_in_a_currency_that_does_not_move_says_so(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let stray = draft("t", "1", "p", "2026-03-10", "x")
            .increase(foreign("1100", 10, "EUR", 1_050))
            .and_then(|d| d.increase(("4000", 1_000)))
            .and_then(|d| d.exchange_gain("USDT", 50));
        assert_refused!(
            ctx.post(&stray.unwrap()).await,
            InvalidEntry,
            "The exchange result in USDT (-50) is not carried by the base amounts of the USDT lines"
        );
    }

    async fn the_line_cap_applies_to_each_line_not_each_transfer(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.accounting.config_mut().max_line_amount = Some(100);
        // 150 splits into transfers of 100 and 50 against the two credits.
        let over = draft("t", "1", "p", "2026-03-10", "x")
            .increase(("1100", 150))
            .and_then(|d| d.increase(("4000", 100)))
            .and_then(|d| d.increase(("2300", 50)))
            .unwrap();

        assert_refused!(ctx.preview(&over).await, InvalidEntry, "Base amount 150 on 1100 exceeds");
        assert_refused!(ctx.post(&over).await, InvalidEntry, "Base amount 150 on 1100 exceeds");
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn a_declared_exchange_result_must_equal_the_gap_its_lines_carry(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        // The lines differ by 1000; a declared 999 would be rewritten to 1000 by the rounding row.
        let settle = |gain: i64| {
            draft("t", &gain.to_string(), "p", "2026-03-10", "Settle")
                .increase(usdt("1150", 100_000_000, 11_000))
                .and_then(|d| d.decrease(usdt("1250", 100_000_000, 10_000).party(&user())))
                .and_then(|d| d.exchange_gain("USDT", gain))
                .unwrap()
        };

        assert_refused!(
            ctx.post(&settle(999)).await,
            InvalidEntry,
            "The exchange result in USDT (-999) is not carried by the base amounts"
        );
        ctx.post(&settle(1_000)).await.unwrap();
        assert_eq!(1_000, ctx.bal("7900").await);
    }

    async fn the_exchange_account_is_a_revenue_or_expense_account(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        // Its base balance is the exchange result: an asset would never be swept at year end.
        ctx.seed(&[ChartAccount::new("1960", "Currency position", AccountType::Asset)]).await;
        ctx.use_exchange_account(Some("1960")).await;

        let bought = ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await;
        assert_refused!(bought, InvalidEntry, "be a revenue or expense account");
    }

    async fn an_exchange_result_in_the_base_currency_is_refused(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let base = draft("t", "1", "p", "2026-03-10", "x")
            .increase(("1100", 100))
            .and_then(|d| d.increase(("4000", 100)))
            .and_then(|d| d.exchange_gain("USD", 10));
        assert_refused!(ctx.post(&base.unwrap()).await, InvalidEntry, "in a currency other than the base currency");
    }

    async fn a_direct_row_on_the_exchange_account_is_reported(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let march = (day("2026-03-01"), day("2026-03-31"));
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, march.0, march.1).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap().id;
        let (exchange, cash) = (ctx.account("7900").await.id, ctx.account("1100").await.id);
        let (ledger, id, hash) = (ctx.ledger.id.clone(), format!("01raw{:021}", 1), "0".repeat(64));
        let mut tx = ctx.db.begin().await;
        tx.exec(format!(
            "insert into accounting_entries (id, ledger_id, period_id, entry_date, description, source_type, source_id,
                 purpose, fingerprint, transfer_count, created_at)
             values ('{id}', '{ledger}', '{period}', '2026-03-10', 'raw', 'raw', '1', 'raw', '{hash}', 1,
                 '2026-03-15 10:00:00')"
        ))
        .await;
        tx.exec(format!(
            "insert into accounting_transfers (entry_id, ledger_id, entry_date, seq, debit_account_id,
                 credit_account_id, currency, base_currency, amount, base_amount, kind)
             values ('{id}', '{ledger}', '2026-03-10', 1, '{exchange}', '{cash}', 'USD', 'USD', 500, 500, 'normal')"
        ))
        .await;
        tx.commit().await.unwrap();

        let transfer = ctx.db.int("select max(id) from accounting_transfers").await;
        let wanted =
            format!("transfers_match_their_accounts: debit side of transfer {transfer} breaks its account's rules");
        assert_eq!(1, ctx.breaches().await.iter().filter(|found| **found == wanted).count());
    }

    async fn a_declared_result_in_an_exchanged_currency_is_carried_exactly(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();
        // Carried at 10,000, sold for 11,000: the gain is 1,000, not 1,001.
        let sell = |gain: i64| {
            sell(&gain.to_string(), "1150", 10_000).and_then(|d| d.exchange_gain("USDT", gain)).unwrap()
        };

        for wrong in [1_001, 999] {
            assert_refused!(ctx.post(&sell(wrong)).await, InvalidEntry, "must balance exactly");
        }
        ctx.post(&sell(1_000)).await.unwrap();
        assert_eq!((1_000, 0), (ctx.bal("7900").await, ctx.bal("1150").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_holding_sold_at_its_current_value_instead_of_its_carrying_value_is_reported(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.seed(&[
            ChartAccount::new("1160", "USDT at cost", AccountType::Asset).fixed_currency("USDT"),
            ChartAccount::new("1170", "USDT at cost, other", AccountType::Asset).fixed_currency("USDT"),
        ])
        .await;
        for code in ["1160", "1170"] {
            let buy = draft("buy", code, "convert", "2026-03-10", "Buy USDT")
                .increase(usdt(code, 100_000_000, 10_000))
                .and_then(|d| d.decrease(("1100", 10_000)));
            ctx.post(&buy.unwrap()).await.unwrap();
        }

        // Right: relieve the carrying value, declare the gain.
        ctx.post(&sell("1160", "1160", 10_000).and_then(|d| d.exchange_gain("USDT", 1_000)).unwrap()).await.unwrap();
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);

        // Wrong: relieved at today's value, the gain stays on the asset.
        ctx.post(&sell("1170", "1170", 11_000).unwrap()).await.unwrap();
        assert_eq!(
            vec!["empty_holdings_carry_no_value: account 1170 holds no USDT but carries -1000 in the base currency"],
            ctx.breaches().await
        );
    }

    async fn the_rounding_tolerance_stops_at_one_per_converting_line(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.seed(&[ChartAccount::new("1110", "EUR bank", AccountType::Asset).fixed_currency("EUR")]).await;
        let net_zero = |id: &str, gap: i64| {
            draft("r", id, "r", "2026-03-10", "x")
                .increase(usdt("1150", 1_000_000, 100 + gap))
                .and_then(|d| d.increase(usdt("2150", 1_000_000, 100).party(&user())))
        };
        let exchange = |id: &str, gap: i64| {
            draft("x", id, "r", "2026-03-10", "x")
                .increase(usdt("1150", 1_000_000, 100 + gap))
                .and_then(|d| d.decrease(("1100", 100)))
        };
        for (draft, posts, what) in [
            (net_zero("a", 2), true, "a net-zero currency: its two lines absorb 2"),
            (net_zero("b", 3), false, "a net-zero currency: 3 on two lines"),
            (exchange("c", 1), true, "an exchange: its one converting line absorbs 1"),
            (exchange("d", 2), false, "an exchange: 2 on one converting line"),
            // Pooled over the entry this would pass (3 on three converting lines), but each net-zero currency is capped
            // by its own lines.
            (
                net_zero("e", 3)
                    .and_then(|d| d.increase(foreign("1110", 100, "EUR", 110)))
                    .and_then(|d| d.decrease(("1100", 110))),
                false,
                "a net-zero currency inside a larger pool",
            ),
            // A result folded into an exchange row earns no tolerance.
            (
                draft("x", "f", "r", "2026-03-10", "x")
                    .increase(usdt("1150", 1_000_000, 100))
                    .and_then(|d| d.decrease(("1100", 98)))
                    .and_then(|d| d.exchange_gain("USDT", 1)),
                false,
                "a folded result one off",
            ),
        ] {
            let posted = ctx.post(&draft.unwrap()).await;
            if posts {
                assert!(posted.is_ok(), "refused {what}: {posted:?}");
            } else {
                assert_refused!(posted, InvalidEntry);
            }
        }
        assert_eq!(3, ctx.bal("7900").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn revaluation_and_a_later_sale_book_the_exchange_result(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        let run = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        assert_eq!((11_000, 1_000), (ctx.bal("1150").await, ctx.bal("7900").await));
        let again = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        assert_eq!((&run.id, true, false), (&again.id, run.was_recently_created, again.was_recently_created));

        let sale = draft("swap", "2", "convert", "2026-03-15", "Sell USDT")
            .increase(("1100", 11_000))
            .and_then(|d| d.decrease(usdt("1150", 100_000_000, 11_000)));
        ctx.post(&sale.unwrap()).await.unwrap();

        let wallet = balance(&mut ctx, "1150", None, None, None).await;
        assert_eq!((0, 0), (wallet.amount, wallet.base_amount));
        assert_eq!(1_000, ctx.bal("7900").await);
        assert_eq!(0, ctx.units("7900", "USDT").await);
        assert!(ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap().is_balanced().unwrap());
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn revaluation_works_per_party(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&deposit("1", 50_000_000, 5_000, "2026-03-10")).await.unwrap();

        revalue(&mut ctx, "2026-03-14", at(90)).await.unwrap();

        assert_eq!(4_500, ctx.bal_of("2150", &user()).await);
        assert_eq!((4_500, 0), (ctx.bal("1150").await, ctx.bal("7900").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_reversed_revaluation_can_be_redone_at_another_rate(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        let first = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        ctx.reverse(&first, "wrong rate").await.unwrap();
        assert_eq!((10_000, 0), (ctx.bal("1150").await, ctx.bal("7900").await));

        let second = revalue(&mut ctx, "2026-03-14", at(105)).await.unwrap().unwrap();

        assert_ne!(first.id, second.id);
        assert_eq!("revaluation:2", second.purpose);
        assert_eq!((10_500, 500), (ctx.bal("1150").await, ctx.bal("7900").await));
        assert_eq!(100_000_000, ctx.units("1150", "USDT").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn the_year_end_close_moves_value_and_leaves_foreign_units(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.freeze_at("2027-01-10 10:00:00");
        let invoice = draft("inv", "1", "issue", "2026-06-10", "USDT invoice")
            .increase(usdt("1250", 100_000_000, 10_000).party(&user()))
            .and_then(|d| d.increase(usdt("4000", 100_000_000, 10_000)));
        ctx.post(&invoice.unwrap()).await.unwrap();

        let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "2026", "3900", None).await;
        let close = close.unwrap().unwrap();

        // Profit and loss is measured in the base currency: its value moves to retained earnings, while the USDT units
        // stay on the revenue account (the closing rows move the base amount only).
        let sales = balance(&mut ctx, "4000", None, None, Some("USDT")).await;
        let retained = balance(&mut ctx, "3900", None, None, Some("USDT")).await;
        assert_eq!((100_000_000, 0), (sales.amount, sales.base_amount));
        assert_eq!((0, 10_000), (retained.amount, retained.base_amount));
        assert_eq!((0, 10_000), (ctx.bal("4000").await, ctx.bal("3900").await));
        let transfers = ctx.transfers(&close).await;
        assert!(!transfers.is_empty() && transfers.iter().all(|t| t.kind.as_str() == "closing"));
        let (from, to) = (day("2026-01-01"), day("2026-12-31"));
        let income = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();
        assert_eq!(10_000, income.net_income().unwrap());
        assert!(ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap().is_balanced().unwrap());
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_revaluation_cannot_be_backdated_before_a_later_one(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap();

        let message = "A revaluation dated 2026-03-14 exists";
        assert_refused!(revalue(&mut ctx, "2026-03-10", at(105)).await, InvalidEntry, message);
    }

    async fn revaluation_uses_a_usable_exchange_account(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        ctx.change_account("7900", AccountChange::new().archived(true)).await.unwrap();
        assert_refused!(revalue(&mut ctx, "2026-03-14", at(110)).await, InvalidEntry, "Exchange account");
    }

    async fn revaluation_dates_are_capped_like_postings(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();

        assert_refused!(revalue(&mut ctx, "2030-01-01", at(110)).await, InvalidEntry);
    }

    async fn a_reversed_revaluation_no_longer_blocks_earlier_dates(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();
        let later = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        ctx.reverse(&later, "wrong rate").await.unwrap();

        // Back at cost: an unchanged run posts nothing and returns no reversed entry.
        assert_eq!(None, revalue(&mut ctx, "2026-03-14", at(100)).await.unwrap().map(|run| run.id));
        let earlier = revalue(&mut ctx, "2026-03-12", at(105)).await.unwrap().unwrap();

        assert_eq!(10_500, ctx.bal("1150").await);
        assert_eq!(day("2026-03-12"), earlier.entry_date);
    }

    async fn revaluation_totals_past_64_bits_are_refused(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&deposit("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();
        for id in ["2", "3"] {
            let others = draft("dep", id, "deposit", "2026-03-10", "Deposit")
                .increase(usdt("1150", 100_000_000, 10_000))
                .and_then(|d| d.increase(usdt("2150", 100_000_000, 10_000).party(&Reference::new("customer", id))));
            ctx.post(&others.unwrap()).await.unwrap();
        }

        // Three user balances each re-measured to -4e18 (each below 2^62): their exchange total passes 64 bits.
        let huge = |_: &Account, _: &str, units: i64| Ok(if units < 0 { -4_000_000_000_000_000_000 } else { 20_000 });
        assert_refused!(revalue(&mut ctx, "2026-03-14", huge).await, InvalidEntry, "overflow");
    }

    async fn a_redo_after_reversing_a_revaluation_in_a_soft_closed_month(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.start_books_on("2026-03-01").await;
        ctx.freeze_at("2026-04-10 10:00:00");
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        ctx.soft_close("2026-03").await.unwrap();

        let first = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        // An adjusting original: its mirror still fits its soft-closed date.
        let reversal = ctx.reverse(&first, "wrong run").await.unwrap();
        assert_eq!(day("2026-03-14"), reversal.entry_date);
        assert_eq!(10_000, ctx.bal("1150").await);

        let redo = revalue(&mut ctx, "2026-03-14", at(110)).await.unwrap().unwrap();
        assert_eq!("revaluation:2", redo.purpose);
        assert_eq!((11_000, 11_000), (ctx.bal("1150").await, ctx.bal_at("1150", "2026-03-14").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn an_earlier_revaluation_is_not_reversed_under_a_later_one(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        let first = revalue(&mut ctx, "2026-03-10", at(110)).await.unwrap().unwrap();
        let later = revalue(&mut ctx, "2026-03-14", at(105)).await.unwrap().unwrap();

        assert_refused!(ctx.reverse(&first, "rate error").await, CannotReverse);
        assert_eq!(10_500, ctx.bal("1150").await);

        // Latest first, then the earlier one.
        ctx.reverse(&later, "rate error").await.unwrap();
        ctx.reverse(&first, "rate error").await.unwrap();
        assert_eq!(10_000, ctx.bal("1150").await);
    }

    async fn retrying_a_revaluation_reversal_under_a_later_run_returns_the_reversal(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        let first = revalue(&mut ctx, "2026-03-10", at(110)).await.unwrap().unwrap();
        let reversal = ctx.reverse(&first, "rate error").await.unwrap();
        // The reversed run no longer stands, so a later run is allowed...
        revalue(&mut ctx, "2026-03-14", at(105)).await.unwrap();

        // ...and a retry of the committed reversal is a replay, not a refusal.
        assert_eq!(reversal.id, ctx.reverse(&first, "rate error").await.unwrap().id);
        assert_eq!(10_500, ctx.bal("1150").await);
    }

    async fn a_revaluation_is_not_dated_before_a_later_reversal_of_an_earlier_one(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-01-10")).await.unwrap();
        let first = revalue(&mut ctx, "2026-01-31", at(105)).await.unwrap().unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!(day("2026-03-15"), ctx.reverse(&first, "wrong rate").await.unwrap().entry_date);

        // Measured against 10,500 on 02-28, then the reversal would take 500 off again on 03-15.
        assert_refused!(
            revalue(&mut ctx, "2026-02-28", at(103)).await,
            InvalidEntry,
            "A reversal of an earlier revaluation is dated 2026-03-15"
        );

        revalue(&mut ctx, "2026-03-15", at(103)).await.unwrap();
        assert_eq!((10_300, 300), (ctx.bal("1150").await, ctx.bal("7900").await));
    }

    async fn the_refusal_names_the_latest_reversal_that_blocks_a_revaluation(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-01-10")).await.unwrap();
        let first = revalue(&mut ctx, "2026-01-31", at(105)).await.unwrap().unwrap();
        let second = revalue(&mut ctx, "2026-02-10", at(104)).await.unwrap().unwrap();
        ctx.reverse_on(&second, "wrong rate", "2026-03-12").await.unwrap();
        ctx.reverse_on(&first, "wrong rate", "2026-03-14").await.unwrap();

        // Any earlier date named would be refused again.
        let message = "A reversal of an earlier revaluation is dated 2026-03-14";
        assert_refused!(revalue(&mut ctx, "2026-02-28", at(103)).await, InvalidEntry, message);
        assert!(revalue(&mut ctx, "2026-03-14", at(103)).await.unwrap().is_some());
    }

    async fn a_revaluation_never_puts_a_balance_where_verify_warns_of_it(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-01-10")).await.unwrap();
        for target in [i64::MAX, 1 << 62, -(1 << 62), i64::MIN] {
            let refused = revalue(&mut ctx, "2026-03-14", |_, _, _| Ok(target)).await;
            assert_refused!(refused, InvalidEntry, "below 2^62");
        }
        revalue(&mut ctx, "2026-03-14", |_, _, _| Ok((1 << 62) - 1)).await.unwrap();
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_later_revaluation_reversed_on_a_later_date_still_blocks_an_earlier_run(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        let later = revalue(&mut ctx, "2026-03-12", at(120)).await.unwrap().unwrap();
        // Auto-reversed the next day: it stands on 03-12.
        ctx.reverse_on(&later, "auto-reverse", "2026-03-13").await.unwrap();

        let message = "A revaluation dated 2026-03-12 exists";
        assert_refused!(revalue(&mut ctx, "2026-03-10", at(110)).await, InvalidEntry, message);
        assert_eq!(12_000, ctx.bal_at("1150", "2026-03-12").await);
        assert_eq!(10_000, ctx.bal_at("1150", "2026-03-13").await);
    }

    async fn an_earlier_revaluation_is_not_reversed_into_the_days_a_reversed_later_one_stood(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&buy_usdt("1", 100_000_000, 10_000, "2026-03-01")).await.unwrap();
        let first = revalue(&mut ctx, "2026-03-05", at(110)).await.unwrap().unwrap();
        let later = revalue(&mut ctx, "2026-03-12", at(120)).await.unwrap().unwrap();
        ctx.reverse_on(&later, "auto-reverse", "2026-03-13").await.unwrap();

        // Dated 03-05, it would leave 11,000 on 03-12 instead of the closing-rate 12,000.
        assert_refused!(ctx.reverse(&first, "rate error").await, CannotReverse);

        // From the later one's reversal on, nothing stands on top of it.
        ctx.reverse_on(&first, "rate error", "2026-03-13").await.unwrap();
        assert_eq!(12_000, ctx.bal_at("1150", "2026-03-12").await);
        assert_eq!(10_000, ctx.bal_at("1150", "2026-03-13").await);
    }

    async fn a_revaluation_is_not_dated_after_today(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&deposit("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();
        // A rate of a later date is not known, and a posting before that date would leave the run's value behind.
        assert_refused!(revalue(&mut ctx, "2026-03-31", at(105)).await, InvalidEntry, "on or before today");
        assert!(revalue(&mut ctx, "2026-03-15", at(105)).await.unwrap().is_some());
    }

    async fn a_revaluation_target_keeps_the_sign_of_its_units(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.post(&deposit("1", 100_000_000, 10_000, "2026-03-10")).await.unwrap();
        // A magnitude for the user balance (debit-positive -100 USDT) would book about twice the liability as a gain.
        let magnitude = |_: &Account, _: &str, units: i64| Ok(units.abs() * 105 / 1_000_000);
        assert_refused!(revalue(&mut ctx, "2026-03-14", magnitude).await, InvalidEntry, "debit-positive");
        assert_eq!(1, ctx.entry_count().await);

        // A balance with no units is worth nothing (one left empty in both units and base is not even asked).
        let withdrawal = draft("wd", "1", "withdraw", "2026-03-11", "Withdrawal")
            .decrease(usdt("1150", 100_000_000, 9_000))
            .and_then(|d| d.decrease(usdt("2150", 100_000_000, 9_000).party(&user())));
        ctx.post(&withdrawal.unwrap()).await.unwrap();
        assert_refused!(revalue(&mut ctx, "2026-03-14", |_, _, _| Ok(1)).await, InvalidEntry, "0 for no units");
    }

    /// Not in the PHP tests, which would not notice a result that widens the tolerance of the entry it is in.
    async fn an_exchange_result_earns_no_tolerance_for_another_currency(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.seed(&[
            ChartAccount::new("1110", "EUR bank", AccountType::Asset).fixed_currency("EUR"),
            ChartAccount::new("1160", "USDT cold wallet", AccountType::Asset).fixed_currency("USDT"),
        ])
        .await;
        // The USDT result is carried exactly; the EUR exchange is `gap` off, with three converting lines in the entry.
        let exchange = |gap: i64| {
            draft("x", &gap.to_string(), "r", "2026-03-10", "x")
                .increase(usdt("1150", 100, 110))
                .and_then(|d| d.decrease(usdt("1160", 100, 100)))
                .and_then(|d| d.exchange_gain("USDT", 10))
                .and_then(|d| d.increase(foreign("1110", 100, "EUR", 200 + gap)))
                .and_then(|d| d.decrease(("1100", 200)))
                .unwrap()
        };

        assert_refused!(ctx.post(&exchange(4)).await, InvalidEntry, "Base amounts differ by 4");
        ctx.post(&exchange(3)).await.unwrap();
        assert_eq!(13, ctx.bal("7900").await);
    }
}

#[test]
fn an_exchange_result_takes_a_positive_amount_and_says_which_call_to_use() {
    let negative = draft("x", "1", "r", "2026-03-10", "x").exchange_gain("USDT", -5);
    assert_refused!(negative, InvalidArgument, "record a loss with exchange_loss()");
}
