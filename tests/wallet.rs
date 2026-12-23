//! Port of tests/Feature/WalletTest.php: never_negative balances and withdrawal holds, on USDT user wallets.

mod common;

use common::race::{after_waiting, rival};
use common::sql_log::after_first;
use common::{Ctx, assert_refused, day, db_tests, draft, postgres_tests, utc};
use general_ledger::{
    AccountChange, AccountType, Accounting, Balance, ChartAccount, Config, Entry, EntryDraft, Error, HoldStatus,
    InsufficientBalance, Line, NewHold, NewLedger, PartyRule, Reference, Result, TransferKind,
};

/// The books of [`Ctx`] with accounts for wallets.
struct Wallets(Ctx);

impl common::Start for Wallets {
    async fn start(db: common::TestDb) -> Self {
        let mut ctx = Ctx::new(db).await;
        ctx.seed(&[
            ChartAccount::new("1150", "USDT hot wallet", AccountType::Asset).fixed_currency("USDT"),
            liability("2150", "User USDT balances").never_negative(),
            liability("2160", "Withdrawals pending"),
        ])
        .await;
        Self(ctx)
    }
}

fn user() -> Reference {
    Reference::new("customer", 1)
}

/// A liability in USDT, owed to a party.
fn liability(code: &str, name: &str) -> ChartAccount {
    ChartAccount::new(code, name, AccountType::Liability).fixed_currency("USDT").parties(PartyRule::Required)
}

/// Accounts that a revaluation re-measures, for holds.
async fn revaluable_holds(ctx: &mut Ctx) {
    ctx.use_exchange_account(Some("7900")).await;
    ctx.seed(&[
        ChartAccount::new("7900", "Exchange gains and losses", AccountType::Revenue),
        ChartAccount::new("1151", "USDT wallet", AccountType::Asset).fixed_currency("USDT").revaluable(),
        liability("2151", "User balances").never_negative().revaluable(),
        liability("2161", "Pending").never_negative().revaluable(),
    ])
    .await;
}

fn usdt(code: &str, units: i64, base_amount: i64) -> Line {
    Line::new(code, units).currency("USDT").base_amount(base_amount)
}

/// A deposit of the user into `wallet`, owed to them on `balances`.
fn deposit_into(
    wallet: &str,
    balances: &str,
    id: &str,
    date: &str,
    user: &Reference,
    units: i64,
    base: i64,
) -> EntryDraft {
    draft("dep", id, "deposit", date, "Deposit")
        .increase(usdt(wallet, units, base))
        .and_then(|d| d.increase(usdt(balances, units, base).party(user)))
        .unwrap()
}

fn deposit(id: &str, date: &str, units: i64) -> EntryDraft {
    deposit_into("1150", "2150", id, date, &user(), units, units / 10_000)
}

fn withdrawal(id: &str, date: &str, units: i64) -> EntryDraft {
    draft("wd", id, "withdraw", date, "Withdrawal")
        .decrease(usdt("2150", units, units / 10_000).party(&user()))
        .and_then(|d| d.decrease(usdt("1150", units, units / 10_000)))
        .unwrap()
}

/// 100 USDT more on the revaluable accounts.
async fn revaluable_deposit(ctx: &mut Ctx, id: &str, base: i64) {
    let deposit = deposit_into("1151", "2151", id, "2026-03-15", &user(), 100_000_000, base);
    ctx.post(&deposit).await.unwrap();
}

fn document(number: &str) -> Reference {
    Reference::new("withdrawal", number)
}

fn hold(units: i64, base: i64) -> NewHold {
    NewHold::new("2150", "2160", units).party(&user()).currency("USDT").base_amount(base)
}

/// 100 USDT of the user on the revaluable accounts.
fn revaluable_hold(base: i64) -> NewHold {
    NewHold::new("2151", "2161", 100_000_000).party(&user()).currency("USDT").base_amount(base)
}

async fn place(ctx: &mut Ctx, document: &Reference, hold: &NewHold) -> Result<Entry> {
    ctx.accounting.holds(&ctx.ledger).place(&mut ctx.db, document, hold).await
}

async fn settle(ctx: &mut Ctx, document: &Reference, paid_from: &str, paid_base: Option<i64>) -> Result<Entry> {
    ctx.accounting.holds(&ctx.ledger).settle(&mut ctx.db, document, paid_from, paid_base, None, None).await
}

async fn release(ctx: &mut Ctx, document: &Reference) -> Result<Entry> {
    ctx.accounting.holds(&ctx.ledger).release(&mut ctx.db, document, None, None).await
}

async fn status(ctx: &mut Ctx, document: &Reference) -> Option<HoldStatus> {
    ctx.accounting.holds(&ctx.ledger).status(&mut ctx.db, document).await.unwrap()
}

/// Re-measures every balance at what 100 USDT are worth.
async fn revalue(ctx: &mut Ctx, date: &str, worth: i64) -> Option<Entry> {
    let to_base = |_: &_, _: &str, units: i64| Ok(units * worth / 100_000_000);
    ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, day(date), to_base, None).await.unwrap()
}

/// Units and base amount of an account, or of one party there.
async fn carried(ctx: &mut Ctx, code: &str, party: Option<&Reference>) -> (i64, i64) {
    let account = ctx.account(code).await;
    let balance = ctx.accounting.balance(&mut ctx.db, &account, None, party, Some("USDT")).await.unwrap();
    (balance.amount, balance.base_amount)
}

/// How many USDT the user has.
async fn user_units(ctx: &mut Ctx) -> i64 {
    carried(ctx, "2150", Some(&user())).await.0
}

/// How many USDT the user has, and how many wait on the held account.
async fn units(ctx: &mut Ctx) -> (i64, i64) {
    (user_units(ctx).await, carried(ctx, "2160", None).await.0)
}

async fn has_exchange_result(ctx: &mut Ctx, entry: &Entry) -> bool {
    ctx.transfers(entry).await.iter().any(|t| t.kind == TransferKind::ExchangeResult)
}

fn shortfall(result: Result<Entry>) -> InsufficientBalance {
    match result {
        Err(Error::InsufficientBalance(shortfall)) => *shortfall,
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }
}

/// A hold of 100 USD, the ledger's base currency.
async fn base_currency_hold(ctx: &mut Ctx, document: &Reference) {
    let usd = |code: &str, name: &str| {
        ChartAccount::new(code, name, AccountType::Liability).fixed_currency("USD").parties(PartyRule::Required)
    };
    ctx.seed(&[usd("2250", "User USD balances").never_negative(), usd("2260", "USD withdrawals pending")]).await;
    let deposit = usd_deposit("usd", 10_000);
    ctx.post(&deposit).await.unwrap();
    let hold = NewHold::new("2250", "2260", 10_000).party(&user());
    place(ctx, document, &hold).await.unwrap();
}

fn usd_deposit(id: &str, amount: i64) -> EntryDraft {
    draft("dep", id, "deposit", "2026-03-10", "Deposit")
        .increase(("1100", amount))
        .and_then(|d| d.increase(Line::new("2250", amount).party(&user())))
        .unwrap()
}

db_tests! {
    async fn a_user_cannot_withdraw_more_than_they_have(books: Wallets) {
        let mut ctx = books.0;
        let other = Reference::new("customer", 2);
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        ctx.post(&deposit_into("1150", "2150", "2", "2026-03-10", &other, 500_000_000, 50_000)).await.unwrap();

        assert_refused!(ctx.post(&withdrawal("1", "2026-03-11", 150_000_000)).await, InsufficientBalance);
        ctx.post(&withdrawal("2", "2026-03-11", 60_000_000)).await.unwrap();

        assert_eq!(40_000_000, user_units(&mut ctx).await);
        assert_eq!(500_000_000, carried(&mut ctx, "2150", Some(&other)).await.0);
    }

    async fn a_reversal_may_go_negative_and_is_reported(books: Wallets) {
        let mut ctx = books.0;
        let deposit = ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        ctx.post(&withdrawal("1", "2026-03-11", 60_000_000)).await.unwrap();

        // The deposit turns out to be a mistake after the user spent part of it.
        ctx.reverse(&deposit, "chargeback").await.unwrap();

        assert_eq!(-60_000_000, user_units(&mut ctx).await);
        let breaches = ctx.accounting.verify(&mut ctx.db, None).await.unwrap().breaches;
        assert!(breaches.iter().all(|b| b.invariant == "never_negative_balances"), "{breaches:?}");
        assert_eq!(-60_000_000, breaches[0].context["balance"]);
    }

    async fn rows_without_a_party_are_their_own_balance(books: Wallets) {
        let mut ctx = books.0;
        let deposits = ChartAccount::new("2200", "Deposits", AccountType::Liability);
        ctx.seed(&[deposits.parties(PartyRule::Optional).never_negative()]).await;
        let of_customer = Line::new("2200", 100).party(&user());
        let moved = |id: &str| draft("d", id, "move", "2026-03-10", "Move");
        ctx.post(&moved("1").increase(("1100", 100)).unwrap().increase(of_customer.clone()).unwrap()).await.unwrap();

        // The customer's 100 must not cover a withdrawal from the no-party balance.
        let out = moved("2").decrease(("2200", 100)).unwrap().decrease(("1100", 100)).unwrap();
        assert_eq!(None, shortfall(ctx.post(&out).await).party);
        ctx.post(&moved("3").decrease(of_customer).unwrap().decrease(("1100", 100)).unwrap()).await.unwrap();

        assert_eq!(0, ctx.bal("2200").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_hold_is_placed_then_settled(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");

        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();
        assert_eq!((30_000_000, 70_000_000), units(&mut ctx).await);
        assert_eq!(Some(HoldStatus::Held), status(&mut ctx, &withdrawal).await);

        // A second hold cannot take more than what is left.
        let more = place(&mut ctx, &document("WD-2"), &hold(50_000_000, 5_000)).await;
        assert_refused!(more, InsufficientBalance);
        assert_eq!(None, status(&mut ctx, &document("WD-2")).await);

        let settled = settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await.unwrap();
        assert_eq!((30_000_000, 0), units(&mut ctx).await);
        assert_eq!(30_000_000, ctx.units("1150", "USDT").await);
        assert_eq!(Some(HoldStatus::Ended), status(&mut ctx, &withdrawal).await);

        // Settling again is a no-op; releasing a settled hold is refused.
        assert_eq!(settled.id, settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await.unwrap().id);
        assert_refused!(release(&mut ctx, &withdrawal).await, InvalidEntry, "already ended (Hold settled)");
    }

    async fn a_released_hold_gives_the_money_back(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");

        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();
        release(&mut ctx, &withdrawal).await.unwrap();

        assert_eq!((100_000_000, 0), units(&mut ctx).await);
        let settled = settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await;
        assert_refused!(settled, InvalidEntry, "already ended (Hold released)");
    }

    /// The crate never loads a party, so nothing can hide one: the party stored with the placement gets the money back.
    async fn a_hold_ends_for_a_party_hidden_by_a_global_scope(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();

        release(&mut ctx, &withdrawal).await.unwrap();
        assert_eq!(100_000_000, user_units(&mut ctx).await);
    }

    async fn a_contra_never_negative_account_is_guarded_on_its_own_side(books: Wallets) {
        let mut ctx = books.0;
        // A contra asset (e.g. an allowance) increases on the credit side.
        ctx.seed(&[ChartAccount::new("1190", "Allowance", AccountType::Asset).contra().never_negative()]).await;
        let allowance = |id: &str| draft("a", id, "allow", "2026-03-10", "Allowance");
        ctx.post(&allowance("1").increase(("1190", 500)).unwrap().increase(("5000", 500)).unwrap()).await.unwrap();

        let write_off = |id: &str, amount: i64| {
            allowance(id).decrease(("1190", amount)).unwrap().decrease(("5000", amount)).unwrap()
        };
        assert_refused!(ctx.post(&write_off("2", 600)).await, InsufficientBalance);
        ctx.post(&write_off("3", 500)).await.unwrap();
        assert_eq!(0, ctx.bal("1190").await);
    }

    async fn a_never_negative_balance_is_guarded_per_currency(books: Wallets) {
        let mut ctx = books.0;
        ctx.seed(&[ChartAccount::new("2170", "Customer credit", AccountType::Liability).never_negative()]).await;
        let credit = |purpose: &str| draft("c", "1", purpose, "2026-03-10", "Credit");
        let eur = |code: &str| Line::new(code, 100).currency("EUR").base_amount(110);
        ctx.post(&credit("usd").increase(("1100", 100)).unwrap().increase(("2170", 100)).unwrap()).await.unwrap();
        ctx.post(&credit("eur").increase(eur("1100")).unwrap().increase(eur("2170")).unwrap()).await.unwrap();

        // Worth 210 in base, but only 100 of it is USD.
        let refund = draft("c", "2", "refund", "2026-03-11", "Refund");
        let refund = refund.decrease(("2170", 150)).unwrap().decrease(("1100", 150)).unwrap();
        assert_refused!(ctx.post(&refund).await, InsufficientBalance);
        assert_eq!(100, ctx.units("2170", "USD").await);
    }

    /// The crate never reads a party's own row: this is the same release as any other.
    async fn a_hold_ends_after_its_party_row_is_deleted(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();

        release(&mut ctx, &withdrawal).await.unwrap();

        assert_eq!((100_000_000, 0), units(&mut ctx).await);
    }

    async fn a_second_settle_elsewhere_says_the_hold_already_ended(books: Wallets) {
        let mut ctx = books.0;
        ctx.seed(&[ChartAccount::new("1151", "USDT cold wallet", AccountType::Asset).fixed_currency("USDT")]).await;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();
        settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await.unwrap();

        let elsewhere = settle(&mut ctx, &withdrawal, "1151", Some(7_000)).await;
        assert_refused!(elsewhere, InvalidEntry, "already ended (Hold settled) with another outcome");
    }

    async fn a_hold_refuses_accounts_of_another_ledger(books: Wallets) {
        let mut ctx = books.0;
        let new = NewLedger::new("Other", "USD", day("2026-01-01"), "UTC");
        let other = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        let balances = ChartAccount::new("2150", "Balances", AccountType::Liability).parties(PartyRule::Required);
        ctx.accounting.seed_chart(&mut ctx.db, &other, &[balances]).await.unwrap();
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();

        let theirs = ctx.accounting.account(&mut ctx.db, &other, "2150").await.unwrap();
        let hold = NewHold::new(&theirs, "2160", 70_000_000).party(&user()).currency("USDT").base_amount(7_000);
        assert_refused!(place(&mut ctx, &document("WD-1"), &hold).await, InvalidEntry, "its own ledger");
    }

    /// The factory that takes these purposes is private to the crate, so there is no call to refuse.
    async fn the_hold_purposes_belong_to_holds(books: Wallets) {
        let mut ctx = books.0;
        for purpose in ["hold", "hold_end"] {
            let made = EntryDraft::new(&document("WD-1"), purpose, day("2026-03-11"), "x");
            assert_refused!(made, InvalidArgument, "reserved for holds");
        }
        // Other purposes stay free, 'holdings' included.
        let other = draft("withdrawal", "WD-1", "holdings", "2026-03-11", "x");
        let other = other.increase(("1100", 1)).unwrap().increase(("4000", 1)).unwrap();
        assert_eq!("holdings", ctx.post(&other).await.unwrap().purpose);
    }

    async fn place_does_not_replay_a_hold_that_ended(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let hold = hold(70_000_000, 7_000);

        let first = document("WD-1");
        let placed = place(&mut ctx, &first, &hold).await.unwrap();
        let retried = place(&mut ctx, &first, &hold).await.unwrap();
        assert_eq!((placed.id, false), (retried.id, retried.was_recently_created), "a retry while held is a replay");
        release(&mut ctx, &first).await.unwrap();

        let second = document("WD-2");
        place(&mut ctx, &second, &hold).await.unwrap();
        release(&mut ctx, &second).await.unwrap();
        assert_refused!(place(&mut ctx, &second, &hold).await, InvalidEntry, "already placed and is ended");
        assert_eq!((100_000_000, 0), units(&mut ctx).await);
    }

    async fn a_hold_moves_money_between_liabilities_only(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();

        let hold = NewHold::new("1150", "2160", 100).party(&user()).currency("USDT").base_amount(1);
        assert_refused!(place(&mut ctx, &document("WD-1"), &hold).await, InvalidEntry, "between two liability accounts");
    }

    async fn a_future_dated_deposit_does_not_fund_a_withdrawal_today(books: Wallets) {
        let mut ctx = books.0;
        // Within max_future_days; the user has nothing today.
        ctx.post(&deposit("F", "2026-04-04", 100_000_000)).await.unwrap();

        let placed = place(&mut ctx, &document("WD-1"), &hold(100_000_000, 10_000)).await;
        assert_refused!(placed, InsufficientBalance, "on or after 2026-03-15");
        let balances = ctx.account("2150").await;
        let today = Some(day("2026-03-15"));
        let balance = ctx.accounting.balance(&mut ctx.db, &balances, today, Some(&user()), Some("USDT")).await.unwrap();
        assert_eq!(0, balance.amount);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_backdated_decrease_cannot_take_a_balance_negative_in_between(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        ctx.post(&withdrawal("1", "2026-03-11", 100_000_000)).await.unwrap(); // 0
        ctx.post(&deposit("2", "2026-03-13", 100_000_000)).await.unwrap(); // 100

        // 50 out on 03-10 leaves 50 all time, but -50 on 03-11 and 03-12.
        let late = withdrawal("late", "2026-03-10", 50_000_000);
        assert_eq!(-50_000_000, shortfall(ctx.post(&late).await).lowest);
    }

    async fn a_shortfall_hidden_by_a_future_deposit_is_reported(books: Wallets) {
        let mut ctx = books.0;
        let first = ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        ctx.post(&withdrawal("1", "2026-03-11", 100_000_000)).await.unwrap();
        ctx.reverse(&first, "chargeback").await.unwrap(); // -100 from today
        ctx.post(&deposit("F", "2026-04-04", 200_000_000)).await.unwrap(); // +100 all time

        assert_eq!(100_000_000, user_units(&mut ctx).await);
        let breaches = ctx.accounting.verify(&mut ctx.db, None).await.unwrap().breaches;
        assert!(breaches.iter().all(|b| b.invariant == "never_negative_balances"), "{breaches:?}");
        assert_eq!(-100_000_000, breaches[0].context["balance"]);
    }

    async fn holds_record_who_placed_settled_and_released_them(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let admin = Reference::new("customer", 2);
        let (a, b) = (document("WD-1"), document("WD-2"));
        let (first, second) = (hold(30_000_000, 3_000).by(&admin), hold(20_000_000, 2_000).by(&admin));

        let holds = ctx.accounting.holds(&ctx.ledger);
        let entries = [
            holds.place(&mut ctx.db, &a, &first).await.unwrap(),
            holds.settle(&mut ctx.db, &a, "1150", Some(3_000), None, Some(&admin)).await.unwrap(),
            holds.place(&mut ctx.db, &b, &second).await.unwrap(),
            holds.release(&mut ctx.db, &b, None, Some(&admin)).await.unwrap(),
        ];

        for entry in entries {
            assert_eq!(Some(&admin), entry.actor.as_ref());
        }
    }

    async fn settle_takes_the_paying_asset_out_at_its_own_carrying_value(books: Wallets) {
        let mut ctx = books.0;
        ctx.use_exchange_account(Some("7900")).await;
        ctx.seed(&[ChartAccount::new("7900", "Exchange gains and losses", AccountType::Revenue)]).await;
        // The house buys 100 USDT for $90; a user deposits 100 USDT worth $100.
        let buy = draft("buy", "1", "convert", "2026-03-10", "Buy USDT").increase(usdt("1150", 100_000_000, 9_000));
        ctx.post(&buy.unwrap().decrease(("1100", 9_000)).unwrap()).await.unwrap();
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();

        // Weighted average 95: paying 50 USDT relieves 4_750, the user's liability 5_000.
        let (first, second) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &first, &hold(50_000_000, 5_000)).await.unwrap();
        let settled = settle(&mut ctx, &first, "1150", Some(4_750)).await.unwrap();
        assert_eq!((150_000_000, 14_250), carried(&mut ctx, "1150", None).await);
        assert_eq!(250, ctx.bal("7900").await);
        assert!(has_exchange_result(&mut ctx, &settled).await);

        // Paid at more than the liability carried: a loss.
        place(&mut ctx, &second, &hold(50_000_000, 5_000)).await.unwrap();
        settle(&mut ctx, &second, "1150", Some(5_250)).await.unwrap();
        assert_eq!((100_000_000, 9_000), carried(&mut ctx, "1150", None).await);
        assert_eq!(0, ctx.bal("7900").await);
        assert_eq!((0, 0), carried(&mut ctx, "2160", None).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_hold_on_a_revalued_account_ends_at_its_carrying_value(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        ctx.post(&deposit_into("1151", "2151", "1", "2026-03-10", &user(), 200_000_000, 20_000)).await.unwrap();
        let (first, second) = (document("WD-1"), document("WD-2"));
        for document in [&first, &second] {
            place(&mut ctx, document, &revaluable_hold(10_000)).await.unwrap();
        }
        // The rate rises 10%: the pending liability and the wallet are both re-measured, net P&L 0.
        revalue(&mut ctx, "2026-03-15", 11_000).await;
        assert_eq!((22_000, 0), (ctx.bal("2161").await, ctx.bal("7900").await));

        // Paid at the wallet's carrying value: nothing was realized.
        let settled = settle(&mut ctx, &first, "1151", Some(11_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!(0, ctx.bal("7900").await);
        assert!(!settle(&mut ctx, &first, "1151", Some(11_000)).await.unwrap().was_recently_created);

        // Released: the rest goes back at its carrying value, leaving no base value without units.
        release(&mut ctx, &second).await.unwrap();
        assert_eq!((0, 0), carried(&mut ctx, "2161", None).await);
        assert_eq!((100_000_000, 11_000), carried(&mut ctx, "2151", Some(&user())).await);
        assert_eq!((11_000, 0), (ctx.bal("1151").await, ctx.bal("7900").await));
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_reversed_revaluation_does_not_average_the_holds_it_touched(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        revaluable_deposit(&mut ctx, "2", 12_000).await;
        let (a, b) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        place(&mut ctx, &b, &revaluable_hold(12_000)).await.unwrap();
        let run = revalue(&mut ctx, "2026-03-15", 10_000).await.unwrap();
        ctx.reverse(&run, "Wrong rate").await.unwrap();

        // Back at historical values: A carries 10_000 and B 12_000, not 11_000 each.
        let settled = settle(&mut ctx, &a, "1151", Some(10_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!(0, ctx.bal("7900").await);
        release(&mut ctx, &b).await.unwrap();
        assert_eq!((100_000_000, 12_000), carried(&mut ctx, "2151", Some(&user())).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_hold_placed_after_a_revaluation_on_its_date_was_not_revalued(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        revaluable_deposit(&mut ctx, "2", 10_000).await;
        let (a, b) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        // Revalued at 1.10 today, then more is deposited and held today at 1.20.
        revalue(&mut ctx, "2026-03-15", 11_000).await;
        revaluable_deposit(&mut ctx, "3", 12_000).await;
        place(&mut ctx, &b, &revaluable_hold(12_000)).await.unwrap();

        // A carries the closing rate (11_000), B its own (12_000), not 11_500 each.
        let settled = settle(&mut ctx, &a, "1151", Some(11_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!((0, 0), carried(&mut ctx, "2161", Some(&a)).await);
        assert_eq!((100_000_000, 12_000), carried(&mut ctx, "2161", Some(&b)).await);
        assert_eq!(0, ctx.bal("7900").await);
    }

    async fn a_row_backdated_behind_a_revaluation_stays_apart_from_the_holds(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        revaluable_deposit(&mut ctx, "2", 10_000).await;
        let (a, b) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        place(&mut ctx, &b, &revaluable_hold(10_000)).await.unwrap();
        revalue(&mut ctx, "2026-03-15", 11_000).await;
        // Written after the run, dated before it: the run never measured it.
        ctx.post(&deposit_into("1151", "2161", "late", "2026-03-12", &user(), 100_000_000, 10_000)).await.unwrap();

        // A carries what the run made of it (11_000), whatever else sits on 2161.
        let settled = settle(&mut ctx, &a, "1151", Some(11_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!((100_000_000, 11_000), carried(&mut ctx, "2161", Some(&b)).await);
        assert_eq!((200_000_000, 21_000), carried(&mut ctx, "2161", None).await);
        assert_eq!(0, ctx.bal("7900").await);
    }

    async fn an_entry_written_after_a_revaluation_sorts_after_it_whatever_its_clock(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        revaluable_deposit(&mut ctx, "2", 10_000).await;
        let (a, b) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        let run = revalue(&mut ctx, "2026-03-15", 11_000).await.unwrap();

        // Written next by another process, on a host whose clock lags: by itself it would make ids below the run's.
        let host = |now: &str| {
            let now = utc(now);
            Accounting::new(Config::default()).with_clock(move || now)
        };
        let here = std::mem::replace(&mut ctx.accounting, host("2026-03-15 01:00:00"));
        revaluable_deposit(&mut ctx, "3", 12_000).await;
        let placed = place(&mut ctx, &b, &revaluable_hold(12_000)).await.unwrap();
        assert!(placed.id > run.id, "{} {}", placed.id, run.id);
        ctx.accounting = here;

        // A carries the closing rate (11_000), B its own (12_000).
        let settled = settle(&mut ctx, &a, "1151", Some(11_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!((100_000_000, 12_000), carried(&mut ctx, "2161", Some(&b)).await);

        // A later run sorts after every entry, a lagging clock's included.
        ctx.freeze_at("2026-03-16 22:00:00");
        revaluable_deposit(&mut ctx, "4", 11_000).await;
        let last = ctx.db.value("select max(id) from accounting_entries").await;
        ctx.accounting = host("2026-03-16 01:00:00");
        let later = revalue(&mut ctx, "2026-03-16", 13_000).await.unwrap();
        assert!(later.id > settled.id && later.id > last, "{} {last}", later.id);
    }

    async fn each_hold_is_revalued_on_its_own(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        for (id, base) in [("1", 10_000), ("2", 12_000), ("3", 9_000)] {
            revaluable_deposit(&mut ctx, id, base).await;
        }
        let (a, b) = (document("WD-1"), document("WD-2"));
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        place(&mut ctx, &b, &revaluable_hold(12_000)).await.unwrap();
        // At 1.10 the run takes A up by 1_000 and B down by 1_000, apart.
        revalue(&mut ctx, "2026-03-15", 11_000).await;
        for document in [&a, &b] {
            assert_eq!((100_000_000, 11_000), carried(&mut ctx, "2161", Some(document)).await);
        }

        let settled = settle(&mut ctx, &a, "1151", Some(11_000)).await.unwrap();
        assert!(!has_exchange_result(&mut ctx, &settled).await);
        assert_eq!((100_000_000, 11_000), carried(&mut ctx, "2161", None).await);
        release(&mut ctx, &b).await.unwrap();
        assert_eq!((0, 0), carried(&mut ctx, "2161", None).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_held_account_must_take_the_document_as_party(books: Wallets) {
        let mut ctx = books.0;
        let no_parties = ChartAccount::new("2162", "Pending, no parties", AccountType::Liability);
        ctx.seed(&[no_parties.fixed_currency("USDT")]).await;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();

        let hold = NewHold::new("2150", "2162", 100).party(&user()).currency("USDT").base_amount(1);
        assert_refused!(place(&mut ctx, &document("WD-1"), &hold).await, InvalidEntry, "takes no party");
    }

    async fn a_hold_does_not_end_when_other_rows_sit_under_its_document(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();
        let stray = deposit_into("1150", "2160", "stray", "2026-03-10", &withdrawal, 10_000_000, 1_000);
        ctx.post(&stray).await.unwrap();

        assert_refused!(
            settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await,
            InvalidEntry,
            "The hold's balance on account 2160 is 80000000 units, not the 70000000 it holds: something other than Holds \
             posted under the held document."
        );
    }

    async fn a_base_currency_hold_does_not_end_when_other_rows_sit_under_its_document(books: Wallets) {
        let mut ctx = books.0;
        let withdrawal = document("WD-1");
        base_currency_hold(&mut ctx, &withdrawal).await;
        // A fee posted under the document: only 95.00 is still held.
        let fee = draft("fee", "1", "fee", "2026-03-15", "Fee").decrease(Line::new("2260", 500).party(&withdrawal));
        ctx.post(&fee.unwrap().increase(("4000", 500)).unwrap()).await.unwrap();

        let settled = settle(&mut ctx, &withdrawal, "1100", None).await;
        assert_refused!(settled, InvalidEntry, "something other than Holds posted under the held document");
        assert_eq!(9_500, ctx.bal_of("2260", &withdrawal).await);
    }

    async fn a_hold_does_not_end_when_another_currency_sits_under_its_document(books: Wallets) {
        let mut ctx = books.0;
        let any_currency = ChartAccount::new("2170", "Withdrawals pending, any currency", AccountType::Liability);
        ctx.seed(&[any_currency.parties(PartyRule::Required)]).await;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        let hold = NewHold::new("2150", "2170", 70_000_000).party(&user()).currency("USDT").base_amount(7_000);
        place(&mut ctx, &withdrawal, &hold).await.unwrap();
        // A fee in EUR under the withdrawal: settling would leave it owed on an ended hold.
        let eur = |code: &str| Line::new(code, 500).currency("EUR").base_amount(550);
        let fee = draft("fee", "1", "fee", "2026-03-15", "Fee").increase(eur("1100"));
        ctx.post(&fee.unwrap().increase(eur("2170").party(&withdrawal)).unwrap()).await.unwrap();

        let settled = settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await;
        assert_refused!(settled, InvalidEntry, "also has 500 EUR (base 550) on account 2170");
        assert_eq!(Some(HoldStatus::Held), status(&mut ctx, &withdrawal).await);
    }

    /// There is no morph map: a user known under another type now is a party of another name. The placement's stored party
    /// gets the money back, and the outcome takes no party for the user.
    async fn a_hold_ends_for_the_party_it_was_placed_for_whatever_became_of_its_alias(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let (a, b, c) = (document("WD-1"), document("WD-2"), document("WD-3"));
        place(&mut ctx, &a, &hold(10_000_000, 1_000)).await.unwrap();
        place(&mut ctx, &b, &hold(10_000_000, 1_000)).await.unwrap();
        release(&mut ctx, &a).await.unwrap();
        settle(&mut ctx, &b, "1150", Some(1_000)).await.unwrap();
        let stored = "select party_type || ' ' || cast(-sum(amount) as text) from accounting_transfer_sides
            where account_id = (select id from accounting_accounts where code = '2150') group by party_type order by 1";
        assert_eq!(["customer 90000000"], *ctx.db.column(stored).await, "no second balance under a new alias");

        let alias = Reference::new("wallet_user", 1);
        ctx.post(&deposit_into("1150", "2150", "alias", "2026-03-10", &alias, 10_000_000, 1_000)).await.unwrap();
        place(&mut ctx, &c, &hold(10_000_000, 1_000).party(&alias)).await.unwrap();
        release(&mut ctx, &c).await.unwrap();
        assert_eq!(["customer 90000000", "wallet_user 10000000"], *ctx.db.column(stored).await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_base_currency_hold_settles_and_releases_at_its_amount(books: Wallets) {
        let mut ctx = books.0;
        let paid = document("WD-1");
        base_currency_hold(&mut ctx, &paid).await;
        assert_refused!(settle(&mut ctx, &paid, "1100", Some(9_900)).await, InvalidEntry, "paid at its amount");
        let settled = settle(&mut ctx, &paid, "1100", None).await.unwrap();
        let retried = settle(&mut ctx, &paid, "1100", Some(10_000)).await.unwrap();
        assert_eq!(settled.id, retried.id, "a retry is the same outcome");
        assert_eq!([0, 0, 0], [ctx.bal("1100").await, ctx.bal("2250").await, ctx.bal("2260").await]);

        ctx.post(&usd_deposit("usd2", 4_000)).await.unwrap();
        let cancelled = document("WD-2");
        let hold = NewHold::new("2250", "2260", 4_000).party(&user());
        place(&mut ctx, &cancelled, &hold).await.unwrap();
        release(&mut ctx, &cancelled).await.unwrap();
        assert_eq!([4_000, 4_000, 0], [ctx.bal("1100").await, ctx.bal_of("2250", &user()).await, ctx.bal("2260").await]);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    /// PHP listens to the statements. Here a trigger writes down each lock row as it is taken.
    async fn balance_locks_are_taken_in_one_order_however_the_lines_pair(books: Wallets) {
        use AccountType::{Asset, Liability};
        let mut ctx = books.0;
        let guarded = |code: &str, kind| ChartAccount::new(code, code, kind).never_negative();
        ctx.seed(&[guarded("1171", Asset), guarded("1172", Asset), guarded("2171", Liability), guarded("2172", Liability)])
            .await;
        let four = |id: &str| draft("t", id, "p", "2026-03-10", "All four");
        let deposit = ["1171", "1172", "2171", "2172"].iter().try_fold(four("in"), |d, code| d.increase((*code, 100)));
        ctx.post(&deposit.unwrap()).await.unwrap();
        ctx.db
            .exec(if ctx.is_postgres() {
                "create table taken (n bigserial, account_id text);
                 create function note_lock() returns trigger language plpgsql as $$
                     begin insert into taken (account_id) values (new.account_id); return null; end $$;
                 create trigger note_lock after insert or update on accounting_balance_locks
                     for each row execute function note_lock()"
            } else {
                "create table taken (n integer primary key, account_id text);
                 create trigger note_insert after insert on accounting_balance_locks
                     begin insert into taken (account_id) values (new.account_id); end;
                 create trigger note_update after update on accounting_balance_locks
                     begin insert into taken (account_id) values (new.account_id); end"
            })
            .await;

        // Paired, the first takes 2172 before 1172 and the second 1172 before 2172.
        let pairs = [
            ("out-1", [("2171", 10), ("2172", 20), ("1171", 20), ("1172", 10)]),
            ("out-2", [("2171", 20), ("2172", 10), ("1171", 10), ("1172", 20)]),
        ];
        for (id, lines) in pairs {
            let draft = lines.into_iter().try_fold(four(id), |d, line| d.decrease(line));
            ctx.post(&draft.unwrap()).await.unwrap();
        }

        let taken = ctx.db.column("select account_id from taken order by n").await;
        assert_eq!(8, taken.len());
        assert_eq!(taken[..4], taken[4..], "opposite orders would deadlock");
    }

    async fn reversing_a_run_dated_before_an_earlier_written_outcome_clears_what_it_left(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        ctx.freeze_at("2026-03-10 10:00:00");
        ctx.post(&deposit_into("1151", "2151", "1", "2026-03-10", &user(), 100_000_000, 10_000)).await.unwrap();
        let a = document("WD-1");
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        ctx.freeze_at("2026-03-12 10:00:00");
        settle(&mut ctx, &a, "1151", Some(10_000)).await.unwrap();
        // Run later for Mar 11: it measures the hold as still open, and leaves 1_000 on it from Mar 12 on.
        let run = revalue(&mut ctx, "2026-03-11", 11_000).await.unwrap();
        assert_eq!((0, 1_000), carried(&mut ctx, "2161", Some(&a)).await);

        // Reversed the next day, as a run in a close-later workflow is: nothing is left.
        ctx.reverse_on(&run, "auto-reversal", "2026-03-12").await.unwrap();
        assert_eq!((0, 0), carried(&mut ctx, "2161", Some(&a)).await);
    }

    async fn a_document_that_cannot_be_a_party_is_not_held(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let hold = hold(100, 1);

        // A 66-character chain transaction hash.
        let hash = document(&format!("0x{}", "ab".repeat(32)));
        assert_refused!(place(&mut ctx, &hash, &hold).await, InvalidEntry, "at most 64 characters");
        let colon = Reference::new("wallet:withdrawal", 1);
        assert_refused!(place(&mut ctx, &colon, &hold).await, InvalidEntry, "its type no ':'");
    }

    async fn a_revaluation_does_not_ask_for_holds_that_ended(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        for number in ["WD-1", "WD-2"] {
            let hold = NewHold::new("2151", "2161", 50_000_000).party(&user()).currency("USDT").base_amount(5_000);
            place(&mut ctx, &document(number), &hold).await.unwrap();
            release(&mut ctx, &document(number)).await.unwrap();
        }

        let mut asked = Vec::new();
        let to_base = |account: &general_ledger::Account, _: &str, units: i64| {
            asked.push((account.code.clone(), units));
            Ok(units * 11 / 100_000)
        };
        ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, day("2026-03-15"), to_base, None).await.unwrap();
        asked.sort();
        assert_eq!([("1151".to_owned(), 100_000_000), ("2151".to_owned(), -100_000_000)], *asked);
    }

    async fn hold_entries_are_not_reversed(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let (a, b) = (document("WD-1"), document("WD-2"));
        let placed = place(&mut ctx, &a, &hold(30_000_000, 3_000)).await.unwrap();
        place(&mut ctx, &b, &hold(30_000_000, 3_000)).await.unwrap();
        let settled = settle(&mut ctx, &b, "1150", Some(3_000)).await.unwrap();
        let released = release(&mut ctx, &a).await.unwrap();

        for entry in [placed, settled, released] {
            assert_refused!(ctx.reverse(&entry, "undo").await, CannotReverse, "release a hold to cancel it");
        }
        for document in [&a, &b] {
            assert_eq!(Some(HoldStatus::Ended), status(&mut ctx, document).await);
        }
        assert_eq!((70_000_000, 0), units(&mut ctx).await);
    }

    async fn a_failed_payout_goes_back_to_the_user_and_a_new_hold_retries_it(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let first = document("WD-1");
        place(&mut ctx, &first, &hold(70_000_000, 7_000)).await.unwrap();
        settle(&mut ctx, &first, "1150", Some(7_000)).await.unwrap();

        // The chain transaction failed: the units never left the wallet.
        let failed = EntryDraft::new(&first, "payout_failed", day("2026-03-11"), "Payout failed").unwrap();
        let failed = failed.increase(usdt("1150", 70_000_000, 7_000)).unwrap();
        ctx.post(&failed.increase(usdt("2150", 70_000_000, 7_000).party(&user())).unwrap()).await.unwrap();
        assert_eq!(100_000_000, user_units(&mut ctx).await);

        let retry = document("WD-1b");
        place(&mut ctx, &retry, &hold(70_000_000, 7_000)).await.unwrap();
        settle(&mut ctx, &retry, "1150", Some(7_000)).await.unwrap();
        assert_eq!((30_000_000, 0), units(&mut ctx).await);
        assert_eq!(30_000_000, ctx.units("1150", "USDT").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_reversed_run_under_an_ended_hold_is_cleared_by_the_next_run(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        let a = document("WD-1");
        place(&mut ctx, &a, &revaluable_hold(10_000)).await.unwrap();
        let run = revalue(&mut ctx, "2026-03-15", 11_000).await.unwrap();
        settle(&mut ctx, &a, "1151", Some(11_000)).await.unwrap();

        // As for any revaluable balance relieved after a run that is then reversed.
        ctx.reverse(&run, "Wrong rate").await.unwrap();
        assert_eq!((0, -1_000), carried(&mut ctx, "2161", Some(&a)).await);
        revalue(&mut ctx, "2026-03-15", 11_000).await;
        assert_eq!((0, 0), carried(&mut ctx, "2161", Some(&a)).await);
    }

    async fn a_hold_is_placed_only_from_a_never_negative_balance(books: Wallets) {
        let mut ctx = books.0;
        ctx.seed(&[liability("2170", "Unguarded balances")]).await;

        // Without the guard, a hold larger than the balance would post and a settle would pay real assets.
        let hold = NewHold::new("2170", "2160", 1_000_000_000).party(&user()).currency("USDT").base_amount(100_000);
        assert_refused!(place(&mut ctx, &document("WD-1"), &hold).await, InvalidEntry, "mark it never_negative");
    }

    async fn a_foreign_hold_is_settled_with_the_paying_accounts_carrying_value(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();

        // Defaulting to the hold's value would misstate a wallet carried at another value, for good.
        assert_refused!(settle(&mut ctx, &withdrawal, "1150", None).await, InvalidEntry, "paid_base_amount");
        assert_eq!(Some(HoldStatus::Held), status(&mut ctx, &withdrawal).await);
        assert!(settle(&mut ctx, &withdrawal, "1150", Some(7_000)).await.unwrap().was_recently_created);
    }

    async fn never_negative_can_be_turned_on_after_use_but_not_off(books: Wallets) {
        let mut ctx = books.0;
        ctx.seed(&[ChartAccount::new("2250", "User USD balances", AccountType::Liability).parties(PartyRule::Required)])
            .await;
        ctx.post(&usd_deposit("usd", 100)).await.unwrap();
        ctx.change_account("2250", AccountChange::new().never_negative(true)).await.unwrap();

        let overdraw = draft("wd", "usd", "withdraw", "2026-03-11", "Withdrawal")
            .decrease(Line::new("2250", 150).party(&user()))
            .and_then(|d| d.decrease(("1100", 150)));
        // What a wallet screen needs, without parsing the message.
        let InsufficientBalance { account_code, currency, party, lowest, date, .. } =
            shortfall(ctx.post(&overdraw.unwrap()).await);
        assert_eq!(("2250", "USD"), (account_code.as_str(), currency.as_str()));
        assert_eq!((Some(&user()), -50, day("2026-03-11")), (party.as_ref(), lowest, date));

        assert_refused!(ctx.change_account("2250", AccountChange::new().never_negative(false)).await, ImmutableRecord);
    }

    /// Not in PHP: whatever the held account's lines come to, a refused outcome leaves no trace.
    async fn a_refused_outcome_writes_nothing(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        assert_refused!(release(&mut ctx, &document("WD-9")).await, InvalidEntry, "No hold was placed for this document.");
        place(&mut ctx, &document("WD-1"), &hold(70_000_000, 7_000)).await.unwrap();
        assert_refused!(settle(&mut ctx, &document("WD-1"), "9999", Some(7_000)).await, InvalidEntry, "Unknown account 9999");
        assert_refused!(settle(&mut ctx, &document("WD-1"), "1100", Some(-1)).await, InvalidArgument);
        assert_eq!(2, ctx.entry_count().await);
        let balances: Vec<Balance> = {
            let held = ctx.account("2160").await;
            ctx.accounting.balances(&mut ctx.db, &held, None, None).await.unwrap()
        };
        assert_eq!([(70_000_000, 7_000)], *balances.iter().map(|b| (b.amount, b.base_amount)).collect::<Vec<_>>());
    }
}

// Not in PHP, whose tests have one connection: what its locks are for.
postgres_tests! {
    async fn two_outcomes_of_one_hold_at_once_end_it_once(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;
        let (first, second) = (document("WD-1"), document("WD-2"));
        for document in [&first, &second] {
            place(&mut ctx, document, &hold(40_000_000, 4_000)).await.unwrap();
        }

        let holds = ctx.accounting.holds(&ctx.ledger);
        let mut tx = ctx.db.begin().await;
        holds.settle(&mut tx, &first, "1150", Some(4_000), None, None).await.unwrap();
        let released = after_waiting(tx, pid, holds.release(&mut other, &first, None, None)).await;
        assert_refused!(released, InvalidEntry, "This hold already ended (Hold settled) with another outcome");

        let mut tx = ctx.db.begin().await;
        holds.release(&mut tx, &second, None, None).await.unwrap();
        let settle = holds.settle(&mut other, &second, "1150", Some(4_000), None, None);
        assert_refused!(after_waiting(tx, pid, settle).await, InvalidEntry, "already ended (Hold released)");

        assert_eq!((60_000_000, 0), units(&mut ctx).await);
        assert_eq!(5, ctx.entry_count().await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    /// Without that lock the other outcome could end the hold between this one's reads, which would then find no money under
    /// the document and blame a stray posting.
    async fn an_outcome_locks_the_placement_before_it_reads_the_balance(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &hold(70_000_000, 7_000)).await.unwrap();

        let (mut other, accounting, ledger) = (ctx.db.connect().await, ctx.accounting.clone(), ctx.ledger.clone());
        other.exec("set lock_timeout = '300ms'").await;
        let settle = async move {
            let holds = accounting.holds(&ledger);
            holds.settle(&mut other, &document("WD-1"), "1150", Some(7_000), None, None).await
        };
        let holds = ctx.accounting.holds(&ctx.ledger);
        let release = holds.release(&mut ctx.db, &withdrawal, None, None);
        // Right after the release has read the placement.
        let (released, settled) = after_first("accounting_entries", settle, release).await;

        assert!(settled.unwrap_err().to_string().contains("lock timeout"));
        assert!(released.unwrap().was_recently_created);
        assert_eq!((100_000_000, 0), units(&mut ctx).await);
    }

    async fn the_same_outcome_twice_at_once_is_one_entry(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;
        let (withdrawal, hold) = (document("WD-1"), hold(70_000_000, 7_000));

        let holds = ctx.accounting.holds(&ctx.ledger);
        let mut tx = ctx.db.begin().await;
        let placed = holds.place(&mut tx, &withdrawal, &hold).await.unwrap();
        let again = after_waiting(tx, pid, holds.place(&mut other, &withdrawal, &hold)).await.unwrap();
        assert_eq!((&placed.id, false), (&again.id, again.was_recently_created));

        let mut tx = ctx.db.begin().await;
        let settled = holds.settle(&mut tx, &withdrawal, "1150", Some(7_000), None, None).await.unwrap();
        let settle = holds.settle(&mut other, &withdrawal, "1150", Some(7_000), None, None);
        let again = after_waiting(tx, pid, settle).await.unwrap();
        assert_eq!((&settled.id, false), (&again.id, again.was_recently_created));

        assert_eq!((30_000_000, 0), units(&mut ctx).await);
        assert_eq!(3, ctx.entry_count().await);
    }

    async fn two_holds_at_once_cannot_take_more_than_the_user_has(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        let (mut other, pid) = rival(&ctx.db).await;

        let (holds, hold) = (ctx.accounting.holds(&ctx.ledger), hold(70_000_000, 7_000));
        let mut tx = ctx.db.begin().await;
        holds.place(&mut tx, &document("WD-1"), &hold).await.unwrap();
        let second = document("WD-2");
        let refused = after_waiting(tx, pid, holds.place(&mut other, &second, &hold)).await;

        assert_eq!(-40_000_000, shortfall(refused).lowest);
        assert_eq!((30_000_000, 70_000_000), units(&mut ctx).await);
    }

    async fn an_outcome_waits_for_a_revaluation_and_takes_the_value_it_left(books: Wallets) {
        let mut ctx = books.0;
        revaluable_holds(&mut ctx).await;
        revaluable_deposit(&mut ctx, "1", 10_000).await;
        let (mut other, pid) = rival(&ctx.db).await;
        let withdrawal = document("WD-1");
        place(&mut ctx, &withdrawal, &revaluable_hold(10_000)).await.unwrap();

        let mut tx = ctx.db.begin().await;
        let to_base = |_: &_, _: &str, units: i64| Ok(units * 11 / 100_000);
        ctx.accounting.revalue(&mut tx, &ctx.ledger, day("2026-03-15"), to_base, None).await.unwrap();
        let holds = ctx.accounting.holds(&ctx.ledger);
        after_waiting(tx, pid, holds.release(&mut other, &withdrawal, None, None)).await.unwrap();

        assert_eq!((0, 0), carried(&mut ctx, "2161", None).await);
        assert_eq!((100_000_000, 11_000), carried(&mut ctx, "2151", Some(&user())).await);
    }

    async fn an_outcome_is_refused_under_repeatable_read(books: Wallets) {
        let mut ctx = books.0;
        ctx.post(&deposit("1", "2026-03-10", 100_000_000)).await.unwrap();
        place(&mut ctx, &document("WD-1"), &hold(70_000_000, 7_000)).await.unwrap();

        let mut tx = ctx.db.begin().await;
        tx.exec("set transaction isolation level repeatable read").await;
        let released = ctx.accounting.holds(&ctx.ledger).release(&mut tx, &document("WD-1"), None, None).await;
        assert!(released.unwrap_err().to_string().contains("Ending a hold"));
    }
}
