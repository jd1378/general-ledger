//! Changes of ledgers and accounts while something else happens, and what a failed statement of the caller does to a
//! call. The PHP package has no tests for these.

mod common;

use common::race::{after_waiting, rival};
use common::{Ctx, assert_refused, day, db_tests, draft, postgres_tests, sale};
use general_ledger::{AccountChange, AccountType, ChartAccount, LedgerChange, Line, NewHold, PartyRule, Reference};
use serde_json::{Value, json};

/// An object with this many levels.
fn nested(levels: usize) -> Value {
    (1..levels).fold(json!({}), |inner, _| json!({ "a": inner }))
}

postgres_tests! {
    async fn two_changes_of_a_ledger_at_once_both_stay(mut ctx: Ctx) {
        let (mut other, pid) = rival(&ctx.db).await;
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        let mut tx = ctx.db.begin().await;
        let owner = LedgerChange::new().owner(Some(&Reference::new("team", 7)));
        accounting.update_ledger(&mut tx, &ledger, &owner).await.unwrap();
        let name = LedgerChange::new().name("New name");
        let changed = after_waiting(tx, pid, accounting.update_ledger(&mut other, &ledger, &name)).await.unwrap();
        assert_eq!("New name", changed.name);
        assert_eq!(Some(Reference::new("team", 7)), changed.owner);
    }

    /// The change names the timezone the ledger has at first: it still wins over the one written before it.
    async fn a_setting_changed_meanwhile_is_changed_back(mut ctx: Ctx) {
        let (mut other, pid) = rival(&ctx.db).await;
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        let mut tx = ctx.db.begin().await;
        accounting.update_ledger(&mut tx, &ledger, &LedgerChange::new().timezone("Europe/Berlin")).await.unwrap();
        let change = LedgerChange::new().name("New name").timezone("UTC");
        let changed = after_waiting(tx, pid, accounting.update_ledger(&mut other, &ledger, &change)).await.unwrap();
        assert_eq!(("New name", "UTC"), (changed.name.as_str(), changed.timezone.as_str()));
    }

    async fn a_rule_changed_meanwhile_is_changed_back_unless_it_is_fixed(mut ctx: Ctx) {
        let vat = ctx.account("2300").await;
        for posted in [false, true] {
            let (mut other, pid) = rival(&ctx.db).await;
            let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
            let mut tx = ctx.db.begin().await;
            let contra = AccountChange::new().contra(true);
            accounting.update_account(&mut tx, &vat, &contra).await.unwrap();
            if posted {
                let entry = draft("t", "1", "p", "2026-03-01", "VAT").increase(("1100", 5)).unwrap().decrease(("2300", 5)).unwrap();
                accounting.post(&mut tx, &ledger, &entry).await.unwrap();
            }
            let change = AccountChange::new().name(format!("VAT, posted: {posted}")).contra(false);
            let changed = after_waiting(tx, pid, accounting.update_account(&mut other, &vat, &change)).await;
            if posted {
                assert_refused!(changed, ImmutableRecord, "its posting rules are fixed");
            } else {
                assert!(!changed.unwrap().rules.contra);
            }
        }
    }

    /// The change names the parent the account has at first. Meanwhile the two swap places: it would close a circle.
    async fn a_parent_is_checked_against_the_tree_after_the_wait(mut ctx: Ctx) {
        ctx.seed(&[
            ChartAccount::new("1500", "Upper", AccountType::Asset).group(),
            ChartAccount::new("1510", "Lower", AccountType::Asset).group().parent("1500"),
        ])
        .await;
        let (upper, lower) = (ctx.account("1500").await, ctx.account("1510").await);
        let (mut other, pid) = rival(&ctx.db).await;
        let accounting = ctx.accounting.clone();
        let mut tx = ctx.db.begin().await;
        accounting.update_account(&mut tx, &lower, &AccountChange::new().parent(None)).await.unwrap();
        accounting.update_account(&mut tx, &upper, &AccountChange::new().parent(Some(&lower))).await.unwrap();
        let change = AccountChange::new().name("Lowest").parent(Some(&upper));
        let changed = after_waiting(tx, pid, accounting.update_account(&mut other, &lower, &change)).await;
        assert_refused!(changed, InvalidArgument, "may not form a cycle");
    }

    /// A hard close refers to every account it certifies. If a rename kept it out, the two would wait for each other as soon
    /// as the renaming transaction posts.
    async fn a_rename_does_not_keep_a_hard_close_waiting(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 100, "2026-02-10")).await.unwrap();
        let cash = ctx.account("1100").await;
        let mut other = ctx.db.connect().await;
        other.exec("set lock_timeout = '5s'").await;
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        for (month, change) in
            [("2026-01", AccountChange::new().name("Till")), ("2026-02", AccountChange::new().archived(true))]
        {
            let mut tx = ctx.db.begin().await;
            accounting.update_account(&mut tx, &cash, &change).await.unwrap();
            let period = accounting.hard_close_period(&mut other, &ledger, month, None).await.unwrap();
            assert!(period.is_closed());
            tx.commit().await.unwrap();
        }
        let cash = ctx.account("1100").await;
        assert_eq!(("Till", true), (cash.name.as_str(), cash.archived_at.is_some()));
    }

    /// PostgreSQL fails everything after a failed statement, until the rollback. A call in between must not end the
    /// transaction: what follows would then be saved although nothing before it was.
    async fn a_call_after_a_failed_statement_leaves_the_transaction_failed(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.db.exec("create table notes (id int primary key)").await;
        let (accounting, ledger, cash) = (ctx.accounting.clone(), ctx.ledger.clone(), ctx.account("1100").await);
        for call in 0..5 {
            let mut tx = ctx.db.begin().await;
            tx.exec("insert into notes values (1)").await;
            tx.try_exec("insert into notes values (1)").await.unwrap_err();
            let failed = match call {
                0 => accounting.reverse(&mut tx, &ledger, &entry, "x", None, None).await.is_err(),
                1 => accounting.post(&mut tx, &ledger, &sale("S2", 1, "2026-01-10")).await.is_err(),
                2 => accounting.hard_close_period(&mut tx, &ledger, "2026-01", None).await.is_err(),
                3 => accounting.update_account(&mut tx, &cash, &AccountChange::new().name("Till")).await.is_err(),
                _ => accounting.purge_ledger(&mut tx, &ledger).await.is_err(),
            };
            assert!(failed);
            for id in 2..5 {
                tx.try_exec(format!("insert into notes values ({id})")).await.unwrap_err();
            }
            tx.commit().await.ok();
            assert_eq!(0, ctx.count("notes").await, "after call {call}");
            assert_eq!(1, ctx.entry_count().await);
        }
    }
}

db_tests! {
    async fn meta_is_an_object_that_can_be_read_back(mut ctx: Ctx) {
        for refused in [json!([1]), json!("text"), json!(1), Value::Null] {
            let change = AccountChange::new().meta(Some(refused));
            assert_refused!(ctx.change_account("1100", change).await, InvalidArgument, "is a JSON object");
        }
        let change = AccountChange::new().meta(Some(nested(128)));
        assert_refused!(ctx.change_account("1100", change).await, InvalidArgument, "at most 127 levels");
        assert_refused!(sale("S1", 1, "2026-01-10").meta(nested(128)), InvalidArgument, "at most 127 levels");

        let changed = ctx.change_account("1100", AccountChange::new().meta(Some(nested(127)))).await.unwrap();
        assert_eq!(Some(nested(127)), changed.meta);
        let deep = sale("S1", 1, "2026-01-10").meta(nested(127)).unwrap();
        let entry = ctx.post(&deep).await.unwrap();
        assert_eq!(Some(nested(127)), entry.meta);
        assert_eq!(entry.id, ctx.post(&deep).await.unwrap().id);
    }

    /// The PHP package takes a `meta` deeper than this crate reads. Everything but the account itself goes on.
    async fn nothing_but_the_account_itself_depends_on_its_meta(mut ctx: Ctx) {
        ctx.use_exchange_account(Some("7900")).await;
        ctx.seed(&[
            ChartAccount::new("1150", "USDT wallet", AccountType::Asset).fixed_currency("USDT").revaluable(),
            ChartAccount::new("2150", "Users", AccountType::Liability).never_negative(),
            ChartAccount::new("2160", "Held", AccountType::Liability).parties(PartyRule::Required),
            ChartAccount::new("7900", "Exchange", AccountType::Revenue),
        ])
        .await;
        let cash = ctx.account("1100").await;
        let deep = format!("{}{{}}{}", r#"{"a":"#.repeat(200), "}".repeat(200));
        ctx.db.exec(format!("update accounting_accounts set meta = '{deep}'")).await;
        assert!(ctx.accounting.account(&mut ctx.db, &ctx.ledger, "1100").await.is_err());

        let entry = ctx.post(&sale("S1", 1, "2026-01-10")).await.unwrap();
        ctx.reverse(&entry, "test").await.unwrap();
        ctx.post(&sale("S2", 500, "2026-01-10")).await.unwrap();
        let swap = draft("swap", "1", "convert", "2026-01-11", "Buy USDT")
            .increase(Line::new("1150", 90).currency("USDT").base_amount(100))
            .and_then(|d| d.decrease(("1100", 100)))
            .unwrap();
        ctx.post(&swap).await.unwrap();
        let deposit = draft("dep", "1", "deposit", "2026-01-12", "Deposit");
        ctx.post(&deposit.increase(("1100", 60)).and_then(|d| d.increase(("2150", 60))).unwrap()).await.unwrap();
        for payout in [Reference::new("payout", 1), Reference::new("payout", 2)] {
            let holds = ctx.accounting.holds(&ctx.ledger);
            holds.place(&mut ctx.db, &payout, &NewHold::new("2150", "2160", 20)).await.unwrap();
            match payout.id.as_str() {
                "1" => holds.settle(&mut ctx.db, &payout, "1100", None, None, None).await.unwrap(),
                _ => holds.release(&mut ctx.db, &payout, None, None).await.unwrap(),
            };
        }
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        accounting.revalue(&mut *db, ledger, day("2026-03-14"), |_, _, units| Ok(units * 2), None).await.unwrap().unwrap();
        assert!(accounting.trial_balance(&mut *db, ledger, None).await.unwrap().is_balanced().unwrap());
        assert_eq!(440, accounting.base_balance(&mut *db, &cash, None, None).await.unwrap());
        ctx.freeze_at("2027-01-05 10:00:00");
        ctx.close_year("2026", "3900").await.unwrap().unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!([""; 0], ctx.breaches().await[..]);
        assert_eq!(0, ctx.count("accounting_accounts where meta is null").await);
    }

    async fn a_change_of_an_account_leaves_its_meta_as_it_is(mut ctx: Ctx) {
        let raw = r#"{"n":12345678901234567890123}"#;
        ctx.db.exec(format!("update accounting_accounts set meta = '{raw}' where code = '1100'")).await;
        let meta = "select cast(meta as text) from accounting_accounts where code = '1100'";
        ctx.change_account("1100", AccountChange::new().name("Till")).await.unwrap();
        assert_eq!(raw, ctx.db.value(meta).await.replace(": ", ":"));
        let changed = ctx.change_account("1100", AccountChange::new().meta(None)).await.unwrap();
        assert_eq!((None, "null".into()), (changed.meta, ctx.db.value(meta).await));
    }

    /// These would otherwise come back as errors of the database.
    async fn a_ledger_is_not_pointed_at_what_cannot_be(mut ctx: Ctx) {
        let long = "9".repeat(33);
        for code in [long.as_str(), "79\0"] {
            let refused = ctx.change_ledger(LedgerChange::new().exchange_account(Some(code))).await;
            assert_refused!(refused, InvalidArgument, "An exchange account code");
        }
        assert_refused!(ctx.change_ledger(LedgerChange::new().base_currency("GBP")).await, InvalidEntry, "GBP");
        ctx.change_ledger(LedgerChange::new().base_currency("EUR")).await.unwrap();
        assert_eq!("EUR", ctx.ledger.base_currency);
    }

    async fn an_archived_account_keeps_the_time_it_was_archived(mut ctx: Ctx) {
        let first = ctx.change_account("1100", AccountChange::new().archived(true)).await.unwrap();
        ctx.freeze_at("2026-04-01 00:00:00");
        let again = ctx.change_account("1100", AccountChange::new().archived(true).name("Till")).await.unwrap();
        assert_eq!(first.archived_at, again.archived_at);
        assert_eq!(None, ctx.change_account("1100", AccountChange::new().archived(false)).await.unwrap().archived_at);
    }
}
