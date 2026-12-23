//! InputTest of the PHP package: values a driver would change on the way to the database without an error.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft, sale, sqlite_tests};
use general_ledger::{
    AccountChange, AccountType, ChartAccount, EntryDraft, LedgerChange, Line, NewLedger, Reference, format_number,
};

db_tests! {
    async fn a_nul_byte_is_refused_wherever_text_is_stored_or_looked_up(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let party = Reference::new("customer", "7\0x");
        let new = |id: &str, purpose: &str, text: &str| {
            EntryDraft::new(&Reference::new("test", id), purpose, day("2026-03-10"), text)
        };
        let good = || new("s", "p", "t").unwrap();

        assert_refused!(new("a\0b", "p", "t"), InvalidArgument, "NUL byte");
        assert_refused!(new("s", "a\0b", "t"), InvalidArgument, "NUL byte");
        assert_refused!(new("s", "p", "a\0b"), InvalidArgument, "NUL byte");
        assert_refused!(good().increase(Line::new("1100", 1).memo("a\0b")), InvalidArgument, "NUL byte");
        assert_refused!(good().increase(("1100\0", 1)), InvalidArgument, "NUL byte");
        assert_refused!(good().increase(Line::new("1200", 1).party(&party)), InvalidArgument, "NUL byte");
        assert_refused!(good().by(&party), InvalidArgument, "NUL byte");

        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let closed = accounting.soft_close_period(&mut *db, ledger, "2026-01", Some(&party)).await;
        assert_refused!(closed, InvalidArgument, "NUL byte");
        let reversed = accounting.reverse(&mut *db, ledger, &entry, "bad\0reason", None, None).await;
        assert_refused!(reversed, InvalidArgument, "NUL byte");
        let mut tx = db.begin().await;
        assert_refused!(accounting.next_number(&mut tx, ledger, "INV\0x", "2026").await, InvalidArgument, "NUL byte");
        assert_refused!(accounting.next_number(&mut tx, ledger, "INV", "2026\0x").await, InvalidArgument, "NUL byte");
        tx.rollback().await;
        let receivables = accounting.account(&mut *db, ledger, "1200").await.unwrap();
        let balance = accounting.balance(&mut *db, &receivables, None, Some(&party), None).await;
        assert_refused!(balance, InvalidArgument, "NUL byte");
        assert_refused!(accounting.holds(ledger).status(&mut *db, &party).await, InvalidArgument, "NUL byte");
        assert_refused!(accounting.account(&mut *db, ledger, "1100\0x").await, InvalidArgument, "NUL byte");
        let renamed = accounting.update_account(&mut *db, &receivables, &AccountChange::new().name("a\0b")).await;
        assert_refused!(renamed, InvalidArgument, "NUL byte");
        let chart = [ChartAccount::new("9\0", "x", AccountType::Asset)];
        assert_refused!(accounting.seed_chart(&mut *db, ledger, &chart).await, InvalidArgument, "NUL byte");
        let named = NewLedger::new("a\0b", "USD", day("2026-01-01"), "UTC");
        assert_refused!(accounting.create_ledger(&mut *db, &named).await, InvalidArgument, "NUL byte");
        let currency = accounting.define_currency(&mut *db, "GBP", 2, Some("a\0b")).await;
        assert_refused!(currency, InvalidArgument, "NUL byte");
        assert_refused!(ctx.change_ledger(LedgerChange::new().name("a\0b")).await, InvalidArgument, "NUL byte");
        assert_eq!(1, ctx.entry_count().await);
    }

    /// PHP takes a model whose morph type is empty, which no real one has.
    async fn a_party_or_actor_without_a_type_is_refused(mut ctx: Ctx) {
        let untyped = Reference::new("", 1);
        let new = || draft("t", "1", "p", "2026-03-10", "t");
        assert_refused!(new().increase(Line::new("1200", 1).party(&untyped)), InvalidArgument, "needs a type and a key");
        assert_refused!(new().by(&untyped), InvalidArgument, "needs a type and a key");
        let closed = ctx.accounting.soft_close_period(&mut ctx.db, &ctx.ledger, "2026-01", Some(&untyped)).await;
        assert_refused!(closed, InvalidArgument, "needs a type and a key");
    }

    async fn a_nul_byte_is_refused_in_the_series_of_entries_and_a_new_name_of_a_currency(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.accounting.config_mut().numbering_series = "J\0E".into();
        assert_refused!(ctx.post(&sale("S1", 1, "2026-03-10")).await, InvalidArgument, "NUL byte");
        assert_refused!(format_number("J\0E", "2026", 1), InvalidArgument, "NUL byte");
        let renamed = ctx.accounting.rename_currency(&mut ctx.db, "USD", Some("a\0b")).await;
        assert_refused!(renamed, InvalidArgument, "NUL byte");
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn a_party_loaded_without_its_key_is_refused(mut ctx: Ctx) {
        // With an empty key, every such customer would be one and the same party.
        let keyless = Reference::new("customer", "");
        let new = || draft("t", "1", "p", "2026-03-10", "t");
        assert_refused!(new().increase(Line::new("1200", 1).party(&keyless)), InvalidArgument, "needs a type and a key");
        assert_refused!(new().by(&keyless), InvalidArgument, "needs a type and a key");
        let receivables = ctx.account("1200").await;
        let balance = ctx.accounting.balance(&mut ctx.db, &receivables, None, Some(&keyless), None).await;
        assert_refused!(balance, InvalidArgument, "needs a type and a key");
        let owned = NewLedger::new("x", "USD", day("2026-01-01"), "UTC").owner(&keyless);
        let created = ctx.accounting.create_ledger(&mut ctx.db, &owned).await;
        assert_refused!(created, InvalidArgument, "needs a type and a key");
    }

    async fn a_new_owner_is_checked_as_the_first_one_is(mut ctx: Ctx) {
        let ledger = ctx.ledger.clone();
        let long = "x".repeat(101);
        for (kind, id, text) in [
            ("", "1", "needs a type and a key"),
            ("team", "", "needs a type and a key"),
            (&*long, "1", "at most 100 characters"),
            ("team", &long[..65], "at most 64 characters"),
            ("te\0am", "1", "NUL byte"),
            ("team", "1\0", "NUL byte"),
        ] {
            let change = LedgerChange::new().owner(Some(&Reference::new(kind, id))).name("Not kept");
            let changed = ctx.accounting.update_ledger(&mut ctx.db, &ledger, &change).await;
            assert_refused!(changed, InvalidArgument, text);
        }
        assert_eq!(Some(&ledger), ctx.accounting.ledger(&mut ctx.db, &ledger.id).await.unwrap().as_ref());

        let owner = Reference::new("team", &long[..64]);
        let owned = LedgerChange::new().owner(Some(&owner));
        let changed = ctx.accounting.update_ledger(&mut ctx.db, &ledger, &owned).await.unwrap();
        assert_eq!(Some(&owner), changed.owner.as_ref());
        let changed = ctx.accounting.update_ledger(&mut ctx.db, &ledger, &LedgerChange::new().owner(None)).await.unwrap();
        assert_eq!(None, changed.owner);
    }

    async fn malformed_keys_and_chart_rows_are_named_not_raw_errors(mut ctx: Ctx) {
        for key in ["2026-1", "2026-13", "2026-01\n", "(", ""] {
            assert_refused!(ctx.soft_close(key).await, InvalidArgument, "Not a");
            assert_refused!(ctx.hard_close(key).await, InvalidArgument, "Not a");
            assert_refused!(ctx.reopen(key).await, InvalidArgument, "Not a");
            assert_refused!(ctx.close_year(key, "3900").await, InvalidArgument, "Not a");
        }

        let row = |code: &str, name: &str| [ChartAccount::new(code, name, AccountType::Asset)];
        let blank = NewLedger::new(" ", "USD", day("2026-01-01"), "UTC");
        let Ctx { db, accounting, ledger, .. } = &mut ctx;
        let seeded = accounting.seed_chart(&mut *db, ledger, &row("", "x")).await;
        assert_refused!(seeded, InvalidArgument, "An account code cannot be empty");
        let seeded = accounting.seed_chart(&mut *db, ledger, &row("9", " \n")).await;
        assert_refused!(seeded, InvalidArgument, "An account name cannot be empty");
        assert_refused!(accounting.create_ledger(&mut *db, &blank).await, InvalidArgument, "A ledger name cannot be empty");
        assert_refused!(ctx.change_account("1100", AccountChange::new().name("")).await, InvalidArgument, "cannot be empty");
        assert_refused!(ctx.change_ledger(LedgerChange::new().name("\t")).await, InvalidArgument, "cannot be empty");
        assert_eq!((1, 0), (ctx.count("accounting_ledgers").await, ctx.count("accounting_accounts where code = '9'").await));
        // An account that is there keeps its name, whatever its row says: an application seeds its chart on every start.
        ctx.seed(&row("1100", "")).await;
        assert_eq!("Cash", ctx.account("1100").await.name);
    }

    async fn meta_is_stored_and_read_back(mut ctx: Ctx) {
        let meta = serde_json::json!({"b": [1.0, 0.1, 1e25, {"x": {}}], "a": "کاربر", "n": null, "empty": {}});
        let entry = ctx.post(&sale("S1", 1, "2026-03-10").meta(meta).unwrap()).await.unwrap();
        // As the PHP package writes a float; it reads back as the same number.
        let read = serde_json::json!({"b": [1, 0.1, 1e25, {"x": {}}], "a": "کاربر", "n": null, "empty": {}});
        assert_eq!(Some(&read), entry.meta.as_ref());

        let nothing = ctx.post(&sale("S2", 1, "2026-03-10").meta(serde_json::json!({})).unwrap()).await.unwrap();
        assert_eq!(Some(serde_json::json!({})), nothing.meta);
        let stored = format!("select cast(meta as text) from accounting_entries where id = '{}'", nothing.id);
        assert_eq!("[]", ctx.db.value(stored).await);
    }
}

#[test]
fn meta_is_an_object() {
    for meta in [serde_json::json!([1]), serde_json::json!("text"), serde_json::json!(null)] {
        assert_refused!(sale("S1", 1, "2026-03-10").meta(meta), InvalidArgument);
    }
}

sqlite_tests! {
    async fn every_index_name_fits_mysql(mut ctx: Ctx) {
        // Also PostgreSQL's limit: it cuts a longer name without an error, so its own run would not show one.
        let names = "select name from sqlite_master where type = 'index' and tbl_name like 'accounting_%'";
        let names = ctx.db.column(names).await;
        for name in &names {
            assert!(name.len() <= 63, "{name}");
        }
        assert!(names.iter().any(|name| name == "accounting_period_balances_account_idx"));
    }
}
