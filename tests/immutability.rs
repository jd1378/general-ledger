//! ImmutabilityTest of the PHP package.

mod common;

use std::time::Duration;

use common::{Ctx, assert_refused, db_tests, postgres_tests, sale};
use general_ledger::{AccountChange, LedgerChange, PartyRule};

db_tests! {
    async fn a_currency_created_through_eloquent_is_checked_like_a_defined_one(mut ctx: Ctx) {
        for (code, decimals) in [("usd", 2), ("XYZ", 20)] {
            assert_refused!(ctx.accounting.define_currency(&mut ctx.db, code, decimals, None).await, InvalidArgument);
        }
        assert_eq!(8, ctx.accounting.define_currency(&mut ctx.db, "XYZ", 8, None).await.unwrap().decimals);
    }

    async fn posting_rules_of_a_used_account_are_fixed(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        let change = AccountChange::new().parties(PartyRule::Required);
        assert_refused!(ctx.change_account("1100", change).await, ImmutableRecord);
        assert_eq!(PartyRule::None, ctx.account("1100").await.rules.parties);
    }

    async fn an_account_can_be_renamed(mut ctx: Ctx) {
        ctx.change_account("4000", AccountChange::new().name("Revenue")).await.unwrap();

        assert_eq!("Revenue", ctx.account("4000").await.name);
    }
}

/// Waits until the session of that name waits for a lock.
async fn until_waiting(db: &mut common::TestDb, application: &str) {
    let waiting = format!(
        "select count(*) from pg_stat_activity where application_name = '{application}' and wait_event_type = 'Lock'"
    );
    while db.int(waiting.as_str()).await == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

postgres_tests! {
    /// A posting share-locks the ledger and its accounts: the check must wait for one in flight and keep new ones out until
    /// the write commits.
    async fn a_rule_change_waits_for_a_posting_in_flight_and_then_sees_it(mut ctx: Ctx) {
        let mut other = ctx.db.connect().await;
        let mut watcher = ctx.db.connect().await;
        ctx.db.exec("set application_name = 'the_change_that_waits'").await;
        let cash = ctx.account("1100").await;
        let (berlin, required) =
            (LedgerChange::new().timezone("Europe/Berlin"), AccountChange::new().parties(PartyRule::Optional));

        for (id, change_ledger) in [("S1", true), ("S2", false)] {
            let mut posting = other.begin().await;
            ctx.accounting.post(&mut posting, &ctx.ledger, &sale(id, 1, "2026-03-10")).await.unwrap();
            let Ctx { db, accounting, ledger, .. } = &mut ctx;
            let change = async {
                if change_ledger {
                    accounting.update_ledger(&mut *db, ledger, &berlin).await.map(drop)
                } else {
                    accounting.update_account(&mut *db, &cash, &required).await.map(drop)
                }
            };
            let commit = async {
                until_waiting(&mut watcher, "the_change_that_waits").await;
                posting.commit().await.unwrap();
            };
            let both = async { tokio::join!(change, commit) };
            let (changed, ()) = tokio::time::timeout(Duration::from_secs(20), both).await.unwrap();
            assert_refused!(changed, ImmutableRecord);
        }
    }
}
