//! The guards of the database: row checks and composite foreign keys, and the PostgreSQL triggers. Every raw write here
//! goes around the crate, as a script, an older release or a person at a prompt would. SQLite has the foreign keys and
//! the unique keys only, so the tests that need a check or a trigger run on PostgreSQL.

mod common;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use common::sql_log::{after_first, listen};
use common::{Ctx, TestDb, TestTx, assert_refused, day, db_tests, draft, expense, postgres_tests, sale};
use general_ledger::{
    AccountChange, AccountType, ChartAccount, EntryDraft, Error, HoldStatus, Ledger, LedgerChange, Line, NewHold,
    PartyRule, Period, Reference, Result, install,
};
use tokio::task::JoinHandle;

// ---- Raw rows -----------------------------------------------------------------------------------------------------

/// Columns and what they hold, as SQL.
type Columns<'a> = &'a [(&'a str, &'a str)];

const NO_CHECKSUM: &str = "'0000000000000000000000000000000000000000000000000000000000000000'";

/// `insert into table`, with `row` changed by `other`.
fn insert(table: &str, row: Columns<'_>, other: Columns<'_>) -> String {
    let row: BTreeMap<&str, &str> = row.iter().chain(other).copied().collect();
    let columns: Vec<&str> = row.keys().copied().collect();
    let values: Vec<&str> = row.values().copied().collect();
    format!("insert into {table} ({}) values ({})", columns.join(", "), values.join(", "))
}

fn quoted(text: &str) -> String {
    format!("'{text}'")
}

/// A ULID, as a writer outside the crate makes one.
fn ulid() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).unwrap();
    let millis = u128::try_from(jiff::Timestamp::now().as_millisecond()).unwrap();
    let id = (millis << 80) | (u128::from_be_bytes(bytes) >> 48);
    (0..26).rev().map(|i| char::from(b"0123456789abcdefghjkmnpqrstvwxyz"[(id >> (i * 5)) as usize & 31])).collect()
}

/// An entry in the period of its month, which has a row already.
fn raw_entry(ledger: &Ledger, id: &str, date: &str, transfers: u32, other: Columns<'_>) -> String {
    let period =
        format!("(select id from accounting_periods where ledger_id = '{}' and key = '{}')", ledger.id, &date[..7]);
    let row = [
        ("id", &*quoted(id)),
        ("ledger_id", &quoted(&ledger.id)),
        ("period_id", &period),
        ("entry_date", &quoted(date)),
        ("description", "'raw'"),
        ("source_type", "'raw'"),
        ("source_id", &quoted(id)),
        ("purpose", "'raw'"),
        ("fingerprint", NO_CHECKSUM),
        ("transfer_count", &transfers.to_string()),
        ("created_at", "'2026-03-15 10:00:00'"),
    ];
    insert("accounting_entries", &row, other)
}

/// The id of an account, as SQL.
fn account_id(ledger: &Ledger, code: &str) -> String {
    format!("(select id from accounting_accounts where ledger_id = '{}' and code = '{code}')", ledger.id)
}

/// 1.00 USD on 2026-03-10.
fn raw_transfer(ledger: &Ledger, entry: &str, seq: u32, debit: &str, credit: &str, other: Columns<'_>) -> String {
    let row = [
        ("entry_id", &*quoted(entry)),
        ("ledger_id", &quoted(&ledger.id)),
        ("entry_date", "'2026-03-10'"),
        ("seq", &seq.to_string()),
        ("debit_account_id", &account_id(ledger, debit)),
        ("credit_account_id", &account_id(ledger, credit)),
        ("currency", "'USD'"),
        ("base_currency", "'USD'"),
        ("amount", "100"),
        ("base_amount", "100"),
        ("kind", "'normal'"),
    ];
    insert("accounting_transfers", &row, other)
}

/// An entry of one transfer on 2026-03-10, whole unless `entry` or `transfer` spoils it.
fn raw_pair(ledger: &Ledger, debit: &str, credit: &str, entry: Columns<'_>, transfer: Columns<'_>) -> Vec<String> {
    let id = ulid();
    vec![raw_entry(ledger, &id, "2026-03-10", 1, entry), raw_transfer(ledger, &id, 1, debit, credit, transfer)]
}

fn raw_period(ledger: &Ledger, key: &str, starts_on: &str, ends_before: &str, other: Columns<'_>) -> String {
    let row = [
        ("id", &*quoted(&ulid())),
        ("ledger_id", &quoted(&ledger.id)),
        ("key", &quoted(key)),
        ("fiscal_year", &quoted(&starts_on[..4])),
        ("starts_on", &quoted(starts_on)),
        ("ends_before", &quoted(ends_before)),
        ("status", "'open'"),
    ];
    insert("accounting_periods", &row, other)
}

fn set_purge_flag(ledger_id: &str) -> String {
    format!("select set_config('accounting.purge_ledger', '{ledger_id}', true)")
}

// ---- Attacks ------------------------------------------------------------------------------------------------------

/// Runs the statements in one transaction and commits it: some guards only speak at the commit.
async fn attack<S: AsRef<str>>(db: &mut TestDb, statements: &[S]) -> std::result::Result<(), sqlx::Error> {
    let mut tx = db.begin().await;
    for sql in statements {
        if let Err(e) = tx.try_exec(sql.as_ref()).await {
            tx.rollback().await;
            return Err(e);
        }
    }
    tx.commit().await
}

/// `reason` is a part of the refusal, so another guard, or a typo in the raw SQL, cannot pass for the one meant.
#[track_caller]
fn assert_db_refuses<T>(result: std::result::Result<T, sqlx::Error>, what: &str, reason: &str) {
    match result {
        Err(sqlx::Error::Database(e)) => {
            assert!(e.message().contains(reason), "{what}: {:?} does not contain {reason:?}", e.message());
        }
        Err(e) => panic!("{what}: {e}"),
        Ok(_) => panic!("the database accepted a write it must refuse: {what}"),
    }
}

/// What the attack does wrong is refused by a foreign key: PostgreSQL names it, SQLite does not.
async fn assert_fk_refuses(ctx: &mut Ctx, statements: &[String], what: &str, key: &str) {
    let reason = if ctx.is_postgres() { key } else { "FOREIGN KEY constraint failed" };
    assert_db_refuses(attack(&mut ctx.db, statements).await, what, reason);
}

fn sqlstate(error: &sqlx::Error) -> String {
    error.as_database_error().and_then(|e| e.code()).unwrap_or_else(|| panic!("not a database error: {error}")).into()
}

/// The SQLSTATE a call of the crate failed with, or `None` when it went through.
fn failed_with<T>(result: Result<T>) -> Option<String> {
    match result {
        Ok(_) => None,
        Err(Error::Database(e)) => Some(sqlstate(&e)),
        Err(e) => panic!("{e}"),
    }
}

/// `lock_not_available`: it had to wait.
const WAITED: &str = "55P03";

#[track_caller]
fn assert_waited<T>(result: Result<T>, what: &str) {
    assert_eq!(Some(WAITED), failed_with(result).as_deref(), "{what}");
}

/// `serialization_failure`: worth a retry.
#[track_caller]
fn assert_serialization_failure<T>(result: Result<T>, what: &str) {
    match result {
        Err(e) => {
            assert!(e.is_retryable(), "{what}: {e}");
            assert_eq!(Some("40001"), failed_with(Err::<T, _>(e)).as_deref(), "{what}");
        }
        Ok(_) => panic!("{what}"),
    }
}

// ---- Other processes ----------------------------------------------------------------------------------------------

/// Another process, which does not wait long for a lock.
async fn impatient(db: &TestDb) -> TestDb {
    let mut other = db.connect().await;
    other.exec("set lock_timeout = '300ms'").await;
    other
}

/// Another process that must not have to wait: a regression fails the test instead of hanging it.
async fn patient(db: &TestDb) -> TestDb {
    let mut other = db.connect().await;
    other.exec("set lock_timeout = '2s'").await;
    other
}

/// Whether `sql` has to wait for a lock in another process.
async fn has_to_wait(other: &mut TestDb, sql: &str) -> bool {
    let mut tx = other.begin().await;
    let result = tx.try_exec(sql).await;
    tx.rollback().await;
    match result {
        Ok(_) => false,
        Err(e) => {
            assert_eq!(WAITED, sqlstate(&e), "{e}");
            true
        }
    }
}

/// Another process that runs `statements` in one transaction, and commits once another session waits for its locks: the
/// test then really exercises the wait, however slow the machine. Await the handle: it fails when nobody waited.
async fn hold_in_another_process(db: &TestDb, statements: Vec<String>) -> JoinHandle<()> {
    let mut other = db.connect().await;
    other.exec("begin").await;
    for sql in statements {
        other.exec(sql).await;
    }
    tokio::spawn(async move {
        let started = Instant::now();
        let waiting =
            "select count(*) from pg_locks where not granted and pg_backend_pid() = any(pg_blocking_pids(pid))";
        while other.int(waiting).await == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "nobody waited for the worker's locks");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        other.exec("commit").await;
    })
}

/// A transaction of the caller under REPEATABLE READ. Its snapshot starts here.
async fn begin_repeatable_read(db: &mut TestDb) -> TestTx<'_> {
    let mut tx = db.begin().await;
    tx.exec("set transaction isolation level repeatable read").await;
    tx.exec("select 1 from accounting_ledgers limit 1").await;
    tx
}

// ---- Books --------------------------------------------------------------------------------------------------------

/// The period of a month, created when it has no row yet.
async fn period(ctx: &mut Ctx, key: &str) -> Period {
    let first = day(&format!("{key}-01"));
    ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, first, first).await.unwrap();
    ctx.accounting.period(&mut ctx.db, &ctx.ledger, key).await.unwrap().unwrap()
}

fn wallets() -> ChartAccount {
    ChartAccount::new("2150", "User balances", AccountType::Liability).parties(PartyRule::Required).never_negative()
}

fn usdt_wallet() -> ChartAccount {
    ChartAccount::new("1150", "USDT wallet", AccountType::Asset).fixed_currency("USDT")
}

fn exchange() -> ChartAccount {
    ChartAccount::new("7900", "Exchange", AccountType::Revenue)
}

fn deposit(id: &str, amount: i64, user: &Reference) -> EntryDraft {
    draft("dep", id, "deposit", "2026-03-10", "Deposit")
        .increase(("1100", amount))
        .and_then(|d| d.increase(Line::new("2150", amount).party(user)))
        .unwrap()
}

fn withdrawal(id: &str, amount: i64, user: &Reference) -> EntryDraft {
    draft("wd", id, "withdraw", "2026-03-11", "Withdraw")
        .decrease(Line::new("2150", amount).party(user))
        .and_then(|d| d.decrease(("1100", amount)))
        .unwrap()
}

postgres_tests! {
    async fn entries_and_transfers_are_append_only(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        for (what, sql) in [
            ("entry update", format!("update accounting_entries set description = 'x' where id = '{}'", entry.id)),
            ("transfer update", format!("update accounting_transfers set amount = 1 where entry_id = '{}'", entry.id)),
            ("transfer delete", format!("delete from accounting_transfers where entry_id = '{}'", entry.id)),
        ] {
            assert_db_refuses(ctx.db.try_exec(sql).await, what, "append-only");
        }
    }

    async fn every_row_is_balanced_by_construction(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        for (what, amount, base_amount, reason) in [
            ("negative amount", "-100", "-100", "amounts_check"),
            ("base differs in the base currency", "100", "101", "base_check"),
            ("both zero", "0", "0", "amounts_check"),
        ] {
            let rows = raw_pair(&ctx.ledger, "1100", "4000", &[], &[("amount", amount), ("base_amount", base_amount)]);
            assert_db_refuses(attack(&mut ctx.db, &rows).await, what, reason);
        }
        let rows = raw_pair(&ctx.ledger, "1100", "1100", &[], &[]);
        assert_db_refuses(attack(&mut ctx.db, &rows).await, "same account on both sides", "sides_check");
        assert_eq!(0, ctx.entry_count().await);
    }

    async fn an_entry_missing_a_transfer_fails_at_commit(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &[("transfer_count", "2")], &[]);
        assert_db_refuses(attack(&mut ctx.db, &rows).await, "missing transfer", "has 1 of its 2 transfers");
        assert_eq!(0, ctx.entry_count().await);
    }
}

db_tests! {
    async fn a_complete_raw_entry_is_accepted(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        attack(&mut ctx.db, &raw_pair(&ctx.ledger, "1100", "4000", &[], &[])).await.unwrap();

        assert_eq!(1, ctx.entry_count().await);
    }
}

postgres_tests! {
    async fn transfers_cannot_be_added_to_a_committed_entry(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        let late = raw_transfer(&ctx.ledger, &entry.id, 2, "1100", "4000", &[]);
        assert_db_refuses(ctx.db.try_exec(late).await, "late transfer", "already has its 1 transfers");
    }
}

db_tests! {
    async fn rows_stay_in_their_ledger_and_on_their_entry_date(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        period(&mut ctx, "2026-03").await;

        let theirs = account_id(&other, "1100");
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &[], &[("debit_account_id", &theirs)]);
        assert_fk_refuses(&mut ctx, &rows, "cross-ledger account", "accounting_transfers_debit_fk").await;
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &[], &[("entry_date", "'2026-03-11'")]);
        assert_fk_refuses(&mut ctx, &rows, "transfer dated off its entry", "accounting_transfers_entry_fk").await;
        assert_eq!(0, ctx.entry_count().await);
    }
}

postgres_tests! {
    async fn account_rules_are_enforced_on_raw_transfers(mut ctx: Ctx) {
        ctx.seed(&[usdt_wallet()]).await;
        period(&mut ctx, "2026-03").await;
        let party: Columns<'_> = &[("debit_party_type", "'x'"), ("debit_party_id", "'1'")];
        for (what, debit, other, reason) in [
            ("party on a no-party account", "1100", party, "takes no party"),
            ("control account without party", "1200", &[], "needs a party"),
            ("group account", "1000", &[], "is a group account"),
            ("wrong fixed currency", "1150", &[], "only takes USDT"),
        ] {
            let rows = raw_pair(&ctx.ledger, debit, "4000", &[], other);
            assert_db_refuses(attack(&mut ctx.db, &rows).await, what, reason);
        }
    }

    async fn an_exact_type_overload_does_not_replace_a_guard_helper(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        // Functions of different argument types compete whatever their place in search_path, and an exact match wins
        // over one that needs a cast.
        ctx.db.exec(
            "create function accounting_transfer_side_ok(bpchar, bpchar, varchar, varchar, varchar) returns void \
             language sql as 'select'",
        ).await;

        let rows = raw_pair(&ctx.ledger, "1000", "4000", &[], &[]);
        assert_db_refuses(attack(&mut ctx.db, &rows).await, "group account through an overload", "is a group account");
    }

    async fn the_side_guard_finds_its_account_by_index(mut ctx: Ctx) {
        // A text key compares as id::text, which no index serves: every transfer would scan the accounts of every
        // ledger.
        let types = ctx.db.column(
            "select format_type(unnest(proargtypes[0:1]), null) from pg_proc \
             where proname = 'accounting_transfer_side_ok' and pronamespace = current_schema()::regnamespace",
        ).await;
        let [account, ledger] = &types[..] else { panic!("{types:?}") };

        let mut tx = ctx.db.begin().await;
        tx.exec("set local enable_seqscan = off").await;
        let plan = tx.column(format!(
            "explain select is_postable from accounting_accounts \
             where id = 'x'::{account} and ledger_id = 'y'::{ledger} for share"
        )).await.join("\n");
        assert!(plan.contains("Index"), "{plan}");
    }
}

db_tests! {
    async fn a_reversal_of_a_reversal_is_impossible(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reversal = ctx.reverse(&entry, "typo").await.unwrap();

        let reverses = [
            ("reverses_entry_id", &*quoted(&reversal.id)),
            ("is_reversal", "true"),
            ("reversed_is_reversal", "false"),
        ];
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &reverses, &[]);
        assert_fk_refuses(&mut ctx, &rows, "reversal of a reversal", "accounting_entries_reverses_fk").await;
    }
}

postgres_tests! {
    async fn nothing_is_written_behind_a_close(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();

        for (what, date) in
            [("behind a hard close", "2026-01-15"), ("ordinary entry in a soft-closed period", "2026-02-10")]
        {
            let id = ulid();
            let rows = [
                raw_entry(&ctx.ledger, &id, date, 1, &[]),
                raw_transfer(&ctx.ledger, &id, 1, "1100", "4000", &[("entry_date", &quoted(date))]),
            ];
            assert_db_refuses(attack(&mut ctx.db, &rows).await, what, "inside a closed period");
        }
    }

    async fn a_closed_period_never_reopens(mut ctx: Ctx) {
        let id = ctx.hard_close("2026-01").await.unwrap().id;

        let reopen = format!("update accounting_periods set status = 'open' where id = '{id}'");
        assert_db_refuses(ctx.db.try_exec(reopen).await, "reopen a closed period", "closed and final");
        let delete = format!("delete from accounting_periods where id = '{id}'");
        assert_db_refuses(ctx.db.try_exec(delete).await, "delete a closed period", "cannot be deleted");
    }

    async fn an_open_period_with_a_close_record_cannot_be_deleted(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        ctx.soft_close("2026-02").await.unwrap();
        let reopened = ctx.reopen("2026-02").await.unwrap().id;

        let delete = |id: &str| format!("delete from accounting_periods where id = '{id}'");
        assert_db_refuses(ctx.db.try_exec(delete(&reopened)).await, "delete a reopened period", "never soft-closed");
        let fresh = period(&mut ctx, "2026-04").await.id;
        assert_eq!(1, ctx.db.exec(delete(&fresh)).await);
    }

    async fn a_closed_period_certificate_cannot_be_forged(mut ctx: Ctx) {
        ctx.post(&sale("S1", 500, "2026-01-10")).await.unwrap();
        let january = ctx.hard_close("2026-01").await.unwrap().id;

        // An extra certificate row would roll forward into every balance.
        let forged = certificate_row(&ctx.ledger, &january, "1100", "x:1", 1_000_000, &[]);
        assert_db_refuses(
            ctx.db.try_exec(forged).await,
            "certificate row added to a closed period",
            "certificate of a closed period is final",
        );

        // Closing by hand without a matching certificate would drop the period's rows from balances.
        ctx.post(&sale("S2", 300, "2026-02-10")).await.unwrap();
        let february = period(&mut ctx, "2026-02").await.id;
        assert_db_refuses(
            ctx.db.try_exec(raw_close(&february, 1)).await,
            "closed without a certificate",
            "does not match its entries",
        );
        let born_closed = raw_period(&ctx.ledger, "2026-09", "2026-09-01", "2026-10-01", &[("status", "'closed'")]);
        assert_db_refuses(ctx.db.try_exec(born_closed).await, "period created closed", "created open");

        assert_eq!(800, ctx.bal("1100").await);
        ctx.hard_close("2026-02").await.unwrap();
        assert_eq!(800, ctx.bal("1100").await);
    }

    async fn a_stale_snapshot_cannot_overdraw_a_wallet(mut ctx: Ctx) {
        ctx.seed(&[wallets()]).await;
        let user = ctx.customer.clone();
        ctx.post(&deposit("1", 100, &user)).await.unwrap();
        let warm = ctx.post(&withdrawal("warm", 100, &user)).await.unwrap(); // creates the lock row
        ctx.reverse(&warm, "warm-up").await.unwrap();

        let mut other = patient(&ctx.db).await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        // Another session takes the wallet's balance lock, as a withdrawal does, and commits.
        let locked = other.exec(format!(
            "update accounting_balance_locks set version = version + 1 \
             where account_id = {} and currency = 'USD' and party_key = 'customer:1'",
            account_id(&ctx.ledger, "2150")
        )).await;
        assert_eq!(1, locked);

        let late = ctx.accounting.post(&mut tx, &ctx.ledger, &withdrawal("late", 100, &user)).await;
        assert_serialization_failure(late, "posted from a stale snapshot");
    }

    async fn identities_are_frozen(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.seed(&[ChartAccount::new("1900", "Sub group", AccountType::Asset).parent("1000").group()]).await;

        let account = |ctx: &Ctx, code: &str, set: &str| {
            format!("update accounting_accounts set {set} where id = {}", account_id(&ctx.ledger, code))
        };
        let sub_group = format!("parent_id = {}", account_id(&ctx.ledger, "1900"));
        let assets = format!("parent_id = {}", account_id(&ctx.ledger, "1000"));
        for (what, sql, reason) in [
            ("account type change", account(&ctx, "4000", "type = 'expense'"), "never change"),
            ("rules of a used account", account(&ctx, "1100", "parties = 'required'"), "posting rules are fixed"),
            (
                "ledger timezone",
                format!("update accounting_ledgers set timezone = 'Asia/Tehran' where id = '{}'", ctx.ledger.id),
                "keeps its base currency",
            ),
            (
                "currency decimals",
                "update accounting_currencies set decimals = 8 where code = 'USDT'".into(),
                "never change",
            ),
            ("cycle", account(&ctx, "1000", &sub_group), "may not form a cycle"),
            ("parent of another type", account(&ctx, "2300", &assets), "same ledger and type"),
        ] {
            assert_db_refuses(ctx.db.try_exec(sql).await, what, reason);
        }
    }
}

db_tests! {
    async fn purge_erases_a_whole_ledger_and_nothing_else(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        let entry = ctx.post(&sale("S2", 10_000, "2026-03-10")).await.unwrap();
        ctx.reverse(&entry, "dup").await.unwrap();
        let other = ctx.other_ledger("Other", "UTC").await;
        let entry = ctx.post(&sale("S3", 10_000, "2026-03-10")).await.unwrap();

        if ctx.is_postgres() {
            // The purge flag of one ledger does not unlock another, and cannot rewrite history.
            let delete = format!("delete from accounting_transfers where entry_id = '{}'", entry.id);
            assert_db_refuses(
                attack(&mut ctx.db, &[set_purge_flag(&other.id), delete.clone()]).await,
                "purge flag of another ledger",
                "append-only",
            );
            let rewritten =
                raw_transfer(&ctx.ledger, &entry.id, 1, "1100", "4000", &[("amount", "9"), ("base_amount", "9")]);
            assert_db_refuses(
                attack(&mut ctx.db, &[set_purge_flag(&ctx.ledger.id), delete, rewritten]).await,
                "insert while purging",
                "is being purged",
            );
        }

        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();
        assert_eq!(0, ctx.entry_count().await);
        assert_eq!([other.id], ctx.db.column("select id from accounting_ledgers").await[..]);
        assert_eq!(2, ctx.count("accounting_accounts").await);
    }
}

postgres_tests! {
    async fn an_open_posting_holds_the_ledger_lock_until_it_commits(mut ctx: Ctx) {
        let mut other = impatient(&ctx.db).await;
        let lock = format!("select 1 from accounting_ledgers where id = '{}' for update", ctx.ledger.id);

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-02-10")).await.unwrap();
        assert!(has_to_wait(&mut other, &lock).await);

        tx.commit().await.unwrap();
        assert!(!has_to_wait(&mut other, &lock).await);
    }

    async fn a_running_close_blocks_a_raw_backdated_insert(mut ctx: Ctx) {
        period(&mut ctx, "2026-02").await;
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        // FOR NO KEY UPDATE, not FOR UPDATE: the insert's foreign keys (FOR KEY SHARE) pass it, so only the FOR SHARE
        // of the trigger can block.
        tx.exec(format!("select 1 from accounting_ledgers where id = '{}' for no key update", ctx.ledger.id)).await;
        assert!(has_to_wait(&mut other, &raw_entry(&ctx.ledger, &ulid(), "2026-02-10", 1, &[])).await);
    }

    async fn withdrawals_from_one_wallet_wait_for_each_other_but_not_for_other_wallets(mut ctx: Ctx) {
        ctx.seed(&[wallets()]).await;
        let (user, neighbour) = (ctx.customer.clone(), Reference::new("customer", 2));
        for user in [&user, &neighbour] {
            ctx.post(&deposit(&user.id, 1_000, user)).await.unwrap();
            // Its lock row exists and is committed: waiting for another session's new row would prove nothing.
            ctx.post(&withdrawal(&format!("first-{}", user.id), 1, user)).await.unwrap();
        }
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &withdrawal("1", 600, &user)).await.unwrap();
        let same = ctx.accounting.post(&mut other, &ctx.ledger, &withdrawal("2", 600, &user)).await;
        assert_waited(same, "the same wallet must wait");
        ctx.accounting.post(&mut other, &ctx.ledger, &withdrawal("3", 600, &neighbour)).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn an_open_posting_blocks_the_real_close(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-03-10")).await.unwrap();
        let close = ctx.accounting.hard_close_period(&mut other, &ctx.ledger, "2026-02", None).await;
        assert_waited(close, "the close must wait for the open posting");

        tx.rollback().await;
        // Once the posting is gone the close goes through.
        ctx.accounting.hard_close_period(&mut other, &ctx.ledger, "2026-02", None).await.unwrap();
    }

    async fn an_idempotent_close_does_not_wait_for_postings(mut ctx: Ctx) {
        ctx.hard_close("2026-01").await.unwrap();
        ctx.soft_close("2026-02").await.unwrap();
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-03-10")).await.unwrap();
        // Nothing to change: no exclusive ledger lock.
        ctx.accounting.hard_close_period(&mut other, &ctx.ledger, "2026-01", None).await.unwrap();
        ctx.accounting.soft_close_period(&mut other, &ctx.ledger, "2026-02", None).await.unwrap();
        let closing = ctx.accounting.hard_close_period(&mut other, &ctx.ledger, "2026-02", None).await;
        assert_waited(closing, "a real close still waits for the posting");
    }

    async fn a_running_close_blocks_a_real_posting(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        let mut other = impatient(&ctx.db).await;
        let sale = sale("S1", 100, "2026-03-10");

        let mut tx = ctx.db.begin().await;
        ctx.accounting.hard_close_period(&mut tx, &ctx.ledger, "2026-02", None).await.unwrap();
        let posting = ctx.accounting.post(&mut other, &ctx.ledger, &sale).await;
        assert_waited(posting, "the posting must wait for the running close");

        tx.rollback().await;
        ctx.accounting.post(&mut other, &ctx.ledger, &sale).await.unwrap();
    }

    async fn two_workers_posting_the_same_key_converge_on_one_entry(mut ctx: Ctx) {
        let draft = sale("S1", 100, "2026-03-10");
        period(&mut ctx, "2026-03").await;
        let mut tx = ctx.db.begin().await;
        let fingerprint = ctx.accounting.post(&mut tx, &ctx.ledger, &draft).await.unwrap().fingerprint;
        tx.rollback().await;
        let winner = ulid();

        // Another worker inserts the same key and commits while this one already waits on the unique index: the race
        // must be answered with the winner, not with the unique violation.
        let worker = hold_in_another_process(&ctx.db, vec![
            raw_entry(&ctx.ledger, &winner, "2026-03-10", 1, &[
                ("source_type", "'test_sale'"),
                ("source_id", "'S1'"),
                ("purpose", "'issue'"),
                ("fingerprint", &quoted(&fingerprint)),
            ]),
            raw_transfer(&ctx.ledger, &winner, 1, "1100", "4000", &[]),
        ]).await;
        let entry = ctx.post(&draft).await.unwrap();
        worker.await.unwrap();

        assert_eq!(winner, entry.id);
        assert!(!entry.was_recently_created);
        assert_eq!(1, ctx.entry_count().await);
    }

    async fn a_reversal_racing_another_reversal_is_refused_cleanly(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let theirs = ulid();

        let worker = hold_in_another_process(&ctx.db, vec![
            raw_entry(&ctx.ledger, &theirs, "2026-03-10", 1, &[
                ("reverses_entry_id", &quoted(&original.id)),
                ("is_reversal", "true"),
                ("reversed_is_reversal", "false"),
            ]),
            raw_transfer(&ctx.ledger, &theirs, 1, "4000", "1100", &[]),
        ]).await;
        let ours = ctx.reverse(&original, "typo").await;
        worker.await.unwrap();
        assert_refused!(ours, CannotReverse, &format!("already reversed by {theirs}"));
    }

    async fn first_postings_of_a_year_with_different_settings_wait_for_each_other(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.start_books_on("2025-06-01").await;
        ctx.accounting
            .prepare_periods(&mut ctx.db, &ctx.ledger, day("2025-06-01"), day("2025-07-31"))
            .await
            .unwrap();
        let mut other = impatient(&ctx.db).await;
        let second = sale("S2", 100, "2025-07-10");
        let mut renamed = ctx.accounting.clone();
        renamed.config_mut().numbering_series = "GL".into();
        let mut unnumbered = ctx.accounting.clone();
        unnumbered.config_mut().numbering_enabled = false;

        let mut tx = ctx.db.begin().await;
        let first = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2025-06-10")).await.unwrap();
        assert_eq!(Some("JE-2025-000001"), first.number.as_deref());
        // A process still on other settings must not start 2025 in a second series, or unnumbered.
        for accounting in [&renamed, &unnumbered] {
            let result = accounting.post(&mut other, &ctx.ledger, &second).await;
            assert_waited(result, "the second first posting must wait");
        }
        tx.commit().await.unwrap();

        let second = renamed.post(&mut ctx.db, &ctx.ledger, &second).await.unwrap();
        assert_eq!(Some("JE-2025-000002"), second.number.as_deref());
    }

    async fn postings_of_one_year_wait_for_each_other_only_when_numbered(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        let mut other = impatient(&ctx.db).await;
        for (year, numbered) in [(2025, false), (2026, true)] {
            ctx.accounting.config_mut().numbering_enabled = numbered;
            let sale = |n: u32| sale(&format!("{year}-{n}"), 100, &format!("{year}-02-{}", 9 + n));
            ctx.post(&sale(1)).await.unwrap();

            let mut tx = ctx.db.begin().await;
            ctx.accounting.post(&mut tx, &ctx.ledger, &sale(2)).await.unwrap();
            let third = ctx.accounting.post(&mut other, &ctx.ledger, &sale(3)).await;
            tx.rollback().await;
            if numbered {
                assert_waited(third, "numbered postings wait on the counter");
            } else {
                assert_eq!(None, failed_with(third), "unnumbered postings do not wait");
            }
        }
    }

    async fn a_first_posting_that_commits_midway_still_numbers_the_next_one(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.accounting
            .prepare_periods(&mut ctx.db, &ctx.ledger, day("2026-01-01"), day("2026-03-31"))
            .await
            .unwrap();
        let (mut other, accounting, ledger) = (impatient(&ctx.db).await, ctx.accounting.clone(), ctx.ledger.clone());
        // Right after this posting first looks at the year, another one starts it.
        let first =
            async move { accounting.post(&mut other, &ledger, &sale("first", 10_000, "2026-03-10")).await.unwrap() };

        let second = sale("second", 10_000, "2026-03-10");
        let (second, first) =
            after_first("accounting_sequences", first, ctx.accounting.post(&mut ctx.db, &ctx.ledger, &second)).await;

        assert_eq!(Some("JE-2026-000001"), first.number.as_deref());
        assert_eq!(Some("JE-2026-000002"), second.unwrap().number.as_deref());
        assert_eq!([""; 0], ctx.breaches().await[..]);
    }

    async fn a_reversal_holds_the_ledger_before_it_chooses_its_date(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let (mut other, accounting, ledger) = (impatient(&ctx.db).await, ctx.accounting.clone(), ctx.ledger.clone());
        let close = async move { accounting.soft_close_period(&mut other, &ledger, "2026-01", None).await };

        let (reversal, close) = after_first(
            "max(case when status",
            close,
            ctx.accounting.reverse(&mut ctx.db, &ctx.ledger, &entry, "test", None, None),
        ).await;
        assert_waited(close, "the close waits");
        assert_eq!(day("2026-01-10"), reversal.unwrap().entry_date);
    }

    async fn a_year_end_close_holds_its_retained_earnings_account(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&expense("E1", 100, "2025-05-01")).await.unwrap();
        let retained = ctx.account("3900").await;
        let (mut other, accounting) = (impatient(&ctx.db).await, ctx.accounting.clone());
        let change = async move {
            accounting.update_account(&mut other, &retained, &AccountChange::new().never_negative(true)).await
        };

        let (close, change) = after_first(
            "accounting_transfer_sides",
            change,
            ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "2025", "3900", None),
        ).await;
        assert!(close.unwrap().is_some());
        assert_waited(change, "the rule change waits");
        let flag = "update accounting_accounts set never_negative = true where code = '3900'";
        assert_db_refuses(ctx.db.try_exec(flag).await, "flag on the year-end account", "takes the year-end close");
    }

    /// README.md, "Transactions".
    async fn a_serialization_failure_is_retried_by_the_documented_loop(mut ctx: Ctx) {
        ctx.accounting
            .prepare_periods(&mut ctx.db, &ctx.ledger, day("2026-01-01"), day("2026-03-31"))
            .await
            .unwrap();
        let mut other = patient(&ctx.db).await;
        let draft = sale("S1", 10_000, "2026-03-10");
        let mut attempts = 0;
        let entry = loop {
            attempts += 1;
            let mut tx = begin_repeatable_read(&mut ctx.db).await;
            if attempts == 1 {
                ctx.accounting.soft_close_period(&mut other, &ctx.ledger, "2026-01", None).await.unwrap();
            }
            match ctx.accounting.post(&mut tx, &ctx.ledger, &draft).await {
                Ok(entry) => {
                    tx.commit().await.unwrap();
                    break entry;
                }
                Err(e) if e.is_retryable() && attempts < 3 => tx.rollback().await,
                Err(e) => panic!("{e}"),
            }
        };

        assert_eq!(2, attempts);
        assert!(entry.was_recently_created);
        assert_eq!(1, ctx.entry_count().await);
    }

    async fn adding_a_child_account_does_not_scan_every_ledgers_accounts(mut ctx: Ctx) {
        ctx.db.exec("set session_replication_role = replica").await;
        ctx.db.exec(format!(
            "insert into accounting_accounts (id, ledger_id, code, name, type) \
             select lpad(g::text, 26, '0'), '{}', 'x' || g, 'x', 'asset' from generate_series(1, 5000) g",
            ctx.ledger.id
        )).await;
        ctx.db.exec("set session_replication_role = origin").await;
        ctx.db.exec("analyze accounting_accounts").await;

        let scans = "select seq_scan from pg_stat_xact_user_tables \
                     where relname = 'accounting_accounts' and schemaname = current_schema()";
        // By id: finding the parent by its code is not what is measured.
        let parent = ctx.account("1000").await.id;
        let child = raw_account(&ctx.ledger, "1010", &[("parent_id", &quoted(&parent))]);
        let mut tx = ctx.db.begin().await;
        let before = tx.int(scans).await;
        tx.exec(child).await;
        assert_eq!(before, tx.int(scans).await);
    }

    /// The grants of SECURITY.md.
    async fn the_documented_application_role_can_run_the_books(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let mut owner = ctx.db.connect().await;
        let schema = owner.value("select current_schema()").await;
        // Roles belong to the whole server: one for each run.
        let role = format!("{schema}_app");
        for sql in [
            format!("create role {role}"),
            format!("grant usage on schema {schema} to {role}"),
            format!("grant select, insert, update on all tables in schema {schema} to {role}"),
            format!("grant usage on sequence accounting_transfers_id_seq to {role}"),
        ] {
            owner.exec(sql).await;
        }
        ctx.db.exec(format!("set role {role}")).await;

        // A task of its own, so a failed assertion does not leave the role behind.
        let outcome = tokio::spawn(async move {
            let sale = ctx.post(&sale("S2", 100, "2026-01-11")).await.unwrap();
            ctx.reverse(&sale, "test").await.unwrap();
            ctx.soft_close("2026-01").await.unwrap();
            assert!(ctx.hard_close("2026-01").await.unwrap().is_closed());
            assert_eq!(100, ctx.bal("1100").await);
            assert_eq!([""; 0], ctx.breaches().await[..]);
            let purge = ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await;
            assert_refused!(purge, Database, "permission denied");
        }).await;
        owner.exec(format!("drop owned by {role}")).await;
        owner.exec(format!("drop role {role}")).await;
        outcome.unwrap();
    }
}

db_tests! {
    /// Each constraint on its own: the crate never trips them, so nothing else would miss one.
    async fn the_row_constraints_hold_without_the_package(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let postgres = ctx.is_postgres();
        let named = |postgres_name: &'static str, sqlite_name: &'static str| {
            if postgres { postgres_name } else { sqlite_name }
        };

        let id = ulid();
        let twice = [
            raw_entry(&ctx.ledger, &id, "2026-03-10", 2, &[]),
            raw_transfer(&ctx.ledger, &id, 1, "1100", "4000", &[]),
            raw_transfer(&ctx.ledger, &id, 1, "1100", "4000", &[]),
        ];
        let key = named(
            "accounting_transfers_entry_id_seq_unique",
            "UNIQUE constraint failed: accounting_transfers.entry_id, accounting_transfers.seq",
        );
        assert_db_refuses(attack(&mut ctx.db, &twice).await, "a seq used twice", key);

        let number: Columns<'_> = &[("number", "'JE-2026-000001'")];
        let mut twice = raw_pair(&ctx.ledger, "1100", "4000", number, &[]);
        twice.extend(raw_pair(&ctx.ledger, "1100", "4000", number, &[]));
        let key = named(
            "accounting_entries_ledger_id_number_unique",
            "UNIQUE constraint failed: accounting_entries.ledger_id, accounting_entries.number",
        );
        assert_db_refuses(attack(&mut ctx.db, &twice).await, "a number used twice", key);
        if !postgres {
            return; // SQLite has no checks and no triggers here: verify() reports such rows.
        }

        let empty = [raw_entry(&ctx.ledger, &ulid(), "2026-03-10", 0, &[])];
        assert_db_refuses(attack(&mut ctx.db, &empty).await, "an entry of no transfers", "transfer_count_check");
        let attacks: [(&str, &str, Columns<'_>, &str); 4] = [
            ("a party type without an id", "4000", &[("debit_party_type", "'x'")], "parties_check"),
            ("a credit party id without a type", "1200", &[("credit_party_id", "'x'")], "parties_check"),
            ("a negative base amount", "4000", &[("currency", "'EUR'"), ("base_amount", "-1")], "amounts_check"),
            ("an unknown kind", "4000", &[("kind", "'bogus'")], "kind_check"),
        ];
        for (what, credit, other, reason) in attacks {
            let rows = raw_pair(&ctx.ledger, "1100", credit, &[], other);
            assert_db_refuses(attack(&mut ctx.db, &rows).await, what, reason);
        }

        let in_march = [("period_id", &*quoted(&march))];
        let late = raw_entry(&ctx.ledger, &ulid(), "2026-04-01", 1, &in_march);
        assert_db_refuses(ctx.db.try_exec(late).await, "an entry on the day its period ends", "outside its period");
        ctx.start_books_on("2026-03-05").await;
        let early = raw_entry(&ctx.ledger, &ulid(), "2026-03-04", 1, &in_march);
        assert_db_refuses(ctx.db.try_exec(early).await, "an entry before the books start", "before the books start");
        let close = ["set transaction isolation level repeatable read".into(), raw_close(&march, 0)];
        assert_db_refuses(attack(&mut ctx.db, &close).await, "a raw close under REPEATABLE READ", "READ COMMITTED");
        let ledger = insert("accounting_ledgers", &[
            ("id", &quoted(&ulid())),
            ("name", "'x'"),
            ("base_currency", "'USD'"),
            ("timezone", "'UTC'"),
            ("starts_on", "'2026-01-01'"),
            ("calendar", "'x'"),
            ("fiscal_year_start_month", "13"),
        ], &[]);
        assert_db_refuses(ctx.db.try_exec(ledger).await, "month 13", "fiscal_year_check");
    }
}

postgres_tests! {
    async fn truncate_is_refused(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();

        // Named: with CASCADE, the trigger of another table would refuse too.
        for (table, reason) in [
            ("accounting_transfers", "accounting_transfers cannot be truncated"),
            ("accounting_period_balances", "accounting_period_balances cannot be truncated"),
            ("accounting_entries cascade", "accounting_entries cannot be truncated"),
            ("accounting_periods cascade", "accounting_periods cannot be truncated"),
            ("accounting_ledgers cascade", "cannot be truncated"),
        ] {
            assert_db_refuses(ctx.db.try_exec(format!("truncate {table}")).await, table, reason);
        }
        assert_eq!(100, ctx.bal("1100").await);
    }

    async fn a_raw_close_needs_exactly_the_certificate_rows_of_its_period(mut ctx: Ctx) {
        ctx.post(&sale("S1", 300, "2026-02-10")).await.unwrap();
        let february = period(&mut ctx, "2026-02").await.id;
        let certify = |ctx: &Ctx, rows: &[(&str, i64)]| -> Vec<String> {
            rows.iter().map(|(code, net)| certificate_row(&ctx.ledger, &february, code, "", *net, &[])).collect()
        };

        for (what, rows) in [
            ("a wrong total", &[("1100", 301), ("4000", -300)][..]),
            ("a missing row", &[("1100", 300)]),
            ("a row of zeros the period never touched", &[("1100", 300), ("4000", -300), ("2300", 0)]),
        ] {
            let rows = certify(&ctx, rows);
            attack(&mut ctx.db, &rows).await.unwrap();
            assert_db_refuses(ctx.db.try_exec(raw_close(&february, 1)).await, what, "does not match its entries");
            ctx.db.exec(format!("delete from accounting_period_balances where period_id = '{february}'")).await;
        }

        let rows = certify(&ctx, &[("1100", 300), ("4000", -300)]);
        attack(&mut ctx.db, &rows).await.unwrap();
        assert_eq!(1, ctx.db.exec(raw_close(&february, 1)).await);
    }
}

db_tests! {
    async fn a_stray_certificate_row_does_not_block_the_close(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        ctx.post(&sale("S1", 300, "2026-02-10")).await.unwrap();
        let february = period(&mut ctx, "2026-02").await.id;
        ctx.db.exec(certificate_row(&ctx.ledger, &february, "1100", "x:1", 1, &[])).await;

        ctx.hard_close("2026-02").await.unwrap();

        assert_eq!(300, ctx.bal("1100").await);
        assert_eq!(0, ctx.count("accounting_period_balances where party_key = 'x:1'").await);
    }

    async fn an_entry_cannot_reverse_another_ledgers_entry(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let theirs =
            ctx.accounting.post(&mut ctx.db, &other, &sale("S1", 10_000, "2026-03-10")).await.unwrap();
        period(&mut ctx, "2026-03").await;

        let reverses =
            [("reverses_entry_id", &*quoted(&theirs.id)), ("is_reversal", "true"), ("reversed_is_reversal", "false")];
        let rows = raw_pair(&ctx.ledger, "4000", "1100", &reverses, &[]);
        assert_fk_refuses(&mut ctx, &rows, "cross-ledger reversal", "accounting_entries_reverses_fk").await;
        ctx.accounting
            .reverse(&mut ctx.db, &other, &theirs, "still reversible by its own ledger", None, None)
            .await
            .unwrap();
    }
}

postgres_tests! {
    async fn period_rows_tile_time(mut ctx: Ctx) {
        period(&mut ctx, "2026-02").await;

        let overlapping = raw_period(&ctx.ledger, "Q", "2026-02-15", "2026-03-15", &[]);
        assert_db_refuses(ctx.db.try_exec(overlapping).await, "overlapping period", "overlaps");
    }

    async fn a_purge_refuses_new_rows_in_its_ledger(mut ctx: Ctx) {
        for (what, row) in [
            ("account", raw_account(&ctx.ledger, "9000", &[])),
            ("period", raw_period(&ctx.ledger, "2031-01", "2031-01-01", "2031-02-01", &[])),
        ] {
            let result = attack(&mut ctx.db, &[set_purge_flag(&ctx.ledger.id), row]).await;
            assert_db_refuses(result, what, "being purged");
        }
    }
}

db_tests! {
    async fn counters_currencies_and_certificates_stay_sane(mut ctx: Ctx) {
        assert_eq!(1, next_invoice(&mut ctx).await);

        // An unused currency can be deleted (a typo); a used one cannot. The key's name: since PostgreSQL 18 the
        // message says that the key's RESTRICT setting is violated, not the key.
        let used = ["delete from accounting_currencies where code = 'USD'".into()];
        assert_fk_refuses(&mut ctx, &used, "delete a used currency", "accounting_ledgers_base_currency_foreign").await;
        assert_eq!(1, ctx.db.exec("delete from accounting_currencies where code = 'EUR'").await);
        if !ctx.is_postgres() {
            return;
        }

        let rewind = "update accounting_sequences set next_value = -5";
        assert_db_refuses(ctx.db.try_exec(rewind).await, "negative counter", "only moves forward");
        let postable =
            format!("update accounting_accounts set is_postable = true where id = {}", account_id(&ctx.ledger, "1000"));
        assert_db_refuses(ctx.db.try_exec(postable).await, "group with children made postable", "child accounts");
        let revaluable =
            format!("update accounting_accounts set revaluable = true where id = {}", account_id(&ctx.ledger, "4000"));
        assert_db_refuses(ctx.db.try_exec(revaluable).await, "revaluable revenue", "revaluable_check");
    }
}

postgres_tests! {
    async fn a_close_runs_under_read_committed_only(mut ctx: Ctx) {
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let close = ctx.accounting.hard_close_period(&mut tx, &ctx.ledger, "2026-01", None).await;
        assert_refused!(close, Configuration, "READ COMMITTED");
    }

    async fn a_posting_whose_period_closed_after_its_snapshot_fails_to_serialize(mut ctx: Ctx) {
        let february = period(&mut ctx, "2026-02").await.id;
        let mut other = patient(&ctx.db).await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        other.exec(raw_soft_close(&february)).await;
        let posting = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-02-10")).await;
        assert_serialization_failure(posting, "posted into a period that closed after the snapshot");
    }

    async fn a_raw_close_waits_for_an_open_posting(mut ctx: Ctx) {
        let february = period(&mut ctx, "2026-02").await.id;
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-03-10")).await.unwrap();
        assert!(has_to_wait(&mut other, &raw_close(&february, 0)).await);
        tx.commit().await.unwrap();
    }

    async fn a_posting_share_locks_the_accounts_it_reads_rules_from(mut ctx: Ctx) {
        let sale = sale("S1", 10_000, "2026-03-10");
        let (posted, sql) = listen(ctx.accounting.post(&mut ctx.db, &ctx.ledger, &sale)).await;
        posted.unwrap();

        let read = position(&sql, &["from accounting_accounts where", "code = any(", "for share"]);
        assert!(read < position(&sql, &["insert into accounting_transfers"]), "{sql:#?}");
    }

    async fn reparenting_share_locks_the_ancestors(mut ctx: Ctx) {
        let group = |code: &str, name: &str| ChartAccount::new(code, name, AccountType::Asset).group();
        ctx.seed(&[group("1700", "G"), group("1800", "A").parent("1700"), group("1900", "B")]).await;
        let mut other = impatient(&ctx.db).await;
        let [g, a, b] = ["1700", "1800", "1900"].map(|code| account_id(&ctx.ledger, code));
        let move_under = |child: &str, parent: &str| {
            format!("update accounting_accounts set parent_id = {parent} where id = {child}")
        };

        let mut tx = ctx.db.begin().await;
        tx.exec(move_under(&b, &a)).await; // uncommitted: B under A
        // A under B would close the loop: it must wait for B's change, not miss it.
        assert!(has_to_wait(&mut other, &move_under(&a, &b)).await);
        tx.rollback().await;

        // The walk reaches past the new parent: B under A waits for a change to A's parent G (A itself is not locked
        // here).
        let mut tx = ctx.db.begin().await;
        tx.exec(format!("update accounting_accounts set name = 'G2' where id = {g}")).await;
        assert!(has_to_wait(&mut other, &move_under(&b, &a)).await);
        tx.rollback().await;
        assert!(!has_to_wait(&mut other, &move_under(&b, &a)).await);
    }

    async fn the_first_balance_lock_of_a_wallet_serializes_under_repeatable_read(mut ctx: Ctx) {
        ctx.seed(&[wallets()]).await;
        let user = ctx.customer.clone();
        ctx.post(&deposit("1", 100, &user)).await.unwrap();
        let mut other = patient(&ctx.db).await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        // Another withdrawal creates the wallet's first lock row and commits.
        other.exec(insert("accounting_balance_locks", &[
            ("account_id", &account_id(&ctx.ledger, "2150")),
            ("currency", "'USD'"),
            ("party_key", "'customer:1'"),
            ("version", "1"),
        ], &[])).await;
        let posting = ctx.accounting.post(&mut tx, &ctx.ledger, &withdrawal("1", 80, &user)).await;
        assert_serialization_failure(posting, "the balance check read a stale snapshot");
    }

    async fn a_revaluation_writes_a_new_version_of_the_ledger_row(mut ctx: Ctx) {
        // Like a close: a REPEATABLE READ posting whose snapshot predates the run then fails to serialize on its ledger
        // lock, instead of missing the run when it orders its entry id after it.
        ctx.use_exchange_account(Some("7900")).await;
        ctx.seed(&[exchange(), usdt_wallet().revaluable()]).await;
        let deposit = draft("dep", "1", "deposit", "2026-03-10", "Deposit")
            .increase(Line::new("1150", 100_000_000).currency("USDT").base_amount(10_000))
            .and_then(|d| d.increase(("3000", 10_000)))
            .unwrap();
        ctx.post(&deposit).await.unwrap();
        let version = format!("select xmin::text from accounting_ledgers where id = '{}'", ctx.ledger.id);

        let before = ctx.db.value(version.clone()).await;
        let run = ctx.accounting
            .revalue(&mut ctx.db, &ctx.ledger, day("2026-03-15"), |_, _, units| Ok(units * 11 / 100_000), None)
            .await
            .unwrap();
        assert!(run.is_some());
        assert_ne!(before, ctx.db.value(version).await);
    }

    async fn a_counter_committed_after_the_snapshot_is_never_number_zero(mut ctx: Ctx) {
        let mut other = patient(&ctx.db).await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        other.exec(insert("accounting_sequences", &[
            ("ledger_id", &quoted(&ctx.ledger.id)),
            ("series", "'INV'"),
            ("scope", "'2026'"),
            ("next_value", "2"),
        ], &[])).await;

        let number = ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await;
        assert_serialization_failure(number, "took a number from an invisible counter");
    }

    async fn a_hold_outcome_locks_the_placement(mut ctx: Ctx) {
        let (payout, placed) = held_payout(&mut ctx).await;
        let mut other = impatient(&ctx.db).await;
        let lock = format!("select 1 from accounting_entries where id = '{placed}' for update");
        assert!(!has_to_wait(&mut other, &lock).await);

        let mut tx = ctx.db.begin().await;
        ctx.accounting.holds(&ctx.ledger).release(&mut tx, &payout, None, None).await.unwrap();
        assert!(has_to_wait(&mut other, &lock).await, "an outcome locks the placement");
    }

    async fn a_period_keeps_its_bounds_and_never_reopens_behind_a_close(mut ctx: Ctx) {
        let january = ctx.soft_close("2026-01").await.unwrap().id;
        ctx.accounting.config_mut().sequential_close = false;
        ctx.hard_close("2026-02").await.unwrap();
        let april = period(&mut ctx, "2026-04").await.id;

        let reopen = format!("update accounting_periods set status = 'open' where id = '{january}'");
        assert_db_refuses(
            ctx.db.try_exec(reopen).await,
            "raw reopen behind a hard close",
            "cannot reopen behind a closed period",
        );
        for (column, value) in [
            ("starts_on", "2026-03-15"),
            ("ends_before", "2026-05-15"),
            ("key", "2026-13"),
            ("fiscal_year", "2025"),
        ] {
            let change = format!("update accounting_periods set {column} = '{value}' where id = '{april}'");
            assert_db_refuses(ctx.db.try_exec(change).await, column, "identity and bounds never change");
        }
    }

    async fn a_reversal_row_must_name_what_it_reverses_is_not_a_reversal(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reversal = ctx.reverse(&entry, "typo").await.unwrap();

        // reversed_is_reversal left NULL would skip both the check and the composite foreign key.
        let reverses = [("reverses_entry_id", &*quoted(&reversal.id)), ("is_reversal", "true")];
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &reverses, &[]);
        assert_db_refuses(
            attack(&mut ctx.db, &rows).await,
            "reversal of a reversal with a NULL flag",
            "accounting_entries_reversal_check",
        );
    }
}

db_tests! {
    async fn a_purge_after_a_posting_in_one_transaction_commits(mut ctx: Ctx) {
        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.accounting.purge_ledger(&mut tx, &ctx.ledger).await.unwrap();
        tx.commit().await.unwrap();

        assert_eq!(0, ctx.count("accounting_ledgers").await);
        assert_eq!(0, ctx.entry_count().await);
    }
}

postgres_tests! {
    async fn counters_only_move_forward(mut ctx: Ctx) {
        next_invoice(&mut ctx).await;
        next_invoice(&mut ctx).await;

        for (what, sql, reason) in [
            ("rewound counter", "update accounting_sequences set next_value = 2", "only moves forward"),
            ("deleted counter", "delete from accounting_sequences", "cannot be deleted"),
            ("truncated counters", "truncate accounting_sequences", "cannot be truncated"),
        ] {
            assert_db_refuses(ctx.db.try_exec(sql).await, what, reason);
        }
        assert_eq!(3, next_invoice(&mut ctx).await);
    }

    async fn a_transfer_seq_outside_its_entry_is_refused(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        let rows = raw_pair(&ctx.ledger, "1100", "4000", &[], &[("seq", "0")]);
        assert_db_refuses(attack(&mut ctx.db, &rows).await, "seq 0", "out of range");
    }

    async fn racing_overlapping_periods_cannot_both_commit(mut ctx: Ctx) {
        let first_half = raw_period(&ctx.ledger, "H1", "2027-01-01", "2027-07-01", &[]);
        let worker = hold_in_another_process(&ctx.db, vec![first_half]).await;

        // Waits for the worker's insert to commit, then sees it.
        let overlapping = raw_period(&ctx.ledger, "Q2", "2027-04-01", "2027-10-01", &[]);
        let result = ctx.db.try_exec(overlapping).await;
        worker.await.unwrap();
        assert_db_refuses(result, "racing overlap", "overlaps");
    }

    async fn hold_outcomes_need_read_committed(mut ctx: Ctx) {
        let (payout, _) = held_payout(&mut ctx).await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let release = ctx.accounting.holds(&ctx.ledger).release(&mut tx, &payout, None, None).await;
        assert_refused!(release, Configuration, "READ COMMITTED");
        tx.rollback().await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let soft_close = ctx.accounting.soft_close_period(&mut tx, &ctx.ledger, "2026-02", None).await;
        assert_refused!(soft_close, Configuration, "READ COMMITTED");
        tx.rollback().await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let reopen = ctx.accounting.reopen_period(&mut tx, &ctx.ledger, "2026-02", None).await;
        assert_refused!(reopen, Configuration, "READ COMMITTED");
        tx.rollback().await;

        let status = ctx.accounting.holds(&ctx.ledger).status(&mut ctx.db, &payout).await.unwrap();
        assert_eq!(Some(HoldStatus::Held), status);
    }

    async fn a_reversal_racing_one_with_another_date_is_refused(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let on = Some(day("2026-03-12"));
        let mut tx = ctx.db.begin().await;
        let fingerprint =
            ctx.accounting.reverse(&mut tx, &ctx.ledger, &original, "typo", None, on).await.unwrap().fingerprint;
        tx.rollback().await;
        let theirs = ulid();

        // The same reversal under the real key, dated 2026-03-10, commits while this one runs.
        let worker = hold_in_another_process(&ctx.db, vec![
            raw_entry(&ctx.ledger, &theirs, "2026-03-10", 1, &[
                ("source_type", "'accounting_entry'"),
                ("source_id", &quoted(&original.id)),
                ("purpose", "'reversal'"),
                ("fingerprint", &quoted(&fingerprint)),
                ("reverses_entry_id", &quoted(&original.id)),
                ("is_reversal", "true"),
                ("reversed_is_reversal", "false"),
            ]),
            raw_transfer(&ctx.ledger, &theirs, 1, "4000", "1100", &[]),
        ]).await;
        let ours = ctx.accounting.reverse(&mut ctx.db, &ctx.ledger, &original, "typo", None, on).await;
        worker.await.unwrap();
        assert_refused!(ours, CannotReverse, &format!("already reversed by {theirs} on 2026-03-10"));
    }

    async fn a_revaluation_committed_while_a_reversal_waits_blocks_it(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        let revaluation = |id: &str, run: &str| {
            vec![
                raw_entry(&ctx.ledger, id, "2026-03-10", 1, &[
                    ("source_type", "'accounting_revaluation'"),
                    ("source_id", run),
                    ("purpose", "'revaluation'"),
                ]),
                raw_transfer(&ctx.ledger, id, 1, "1100", "4000", &[]),
            ]
        };
        let id = ulid();
        attack(&mut ctx.db, &revaluation(&id, "'r1'")).await.unwrap();
        let first = ctx.accounting.entry(&mut ctx.db, &ctx.ledger, &id).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
        let later = ulid();

        // A later revaluation that holds the ledger exclusively, as revalue() does.
        let lock = format!("select 1 from accounting_ledgers where id = '{}' for update", ctx.ledger.id);
        let mut statements = vec![lock];
        statements.extend(revaluation(&later, "'r2'"));
        let worker = hold_in_another_process(&ctx.db, statements).await;
        let reversal = ctx.reverse(&first, "rate error").await;
        worker.await.unwrap();
        assert_refused!(reversal, CannotReverse, "A later revaluation stands on top of this one");
    }

    async fn a_posting_share_locks_the_exchange_account_it_checks(mut ctx: Ctx) {
        ctx.use_exchange_account(Some("7900")).await;
        ctx.seed(&[usdt_wallet(), exchange()]).await;
        let swap = draft("swap", "1", "convert", "2026-03-10", "Buy USDT")
            .increase(Line::new("1150", 100).currency("USDT").base_amount(100))
            .and_then(|d| d.decrease(("1100", 100)))
            .unwrap();
        let (posted, sql) = listen(ctx.accounting.post(&mut ctx.db, &ctx.ledger, &swap)).await;
        posted.unwrap();

        // Archiving it waits for the posting instead of slipping in after the check.
        let read = position(&sql, &["from accounting_accounts where ledger_id = $1 and code = $2 for share"]);
        assert!(read < position(&sql, &["insert into accounting_entries"]), "{sql:#?}");
    }

    async fn the_purge_flag_erases_whole_ledgers_only(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap().id;
        let closed = ctx.hard_close("2026-01").await.unwrap().id;

        let attacks = [
            (
                "an entry of a closed period",
                vec![
                    format!("delete from accounting_transfers where entry_id = '{entry}'"),
                    format!("delete from accounting_entries where id = '{entry}'"),
                ],
            ),
            (
                "a certificate row",
                vec![format!(
                    "delete from accounting_period_balances where ctid = \
                     (select ctid from accounting_period_balances where period_id = '{closed}' limit 1)"
                )],
            ),
            (
                "an unused account",
                vec![format!("delete from accounting_accounts where id = {}", account_id(&ctx.ledger, "2300"))],
            ),
        ];
        for (what, mut statements) in attacks {
            statements.insert(0, set_purge_flag(&ctx.ledger.id));
            let result = attack(&mut ctx.db, &statements).await;
            assert_db_refuses(result, what, "only a whole ledger is purged");
        }
        assert_eq!(100, ctx.bal("1100").await);
    }

    async fn clearing_the_purge_flag_before_commit_does_not_free_a_certificate_row(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let closed = ctx.hard_close("2026-01").await.unwrap().id;

        let statements = [
            set_purge_flag(&ctx.ledger.id),
            format!("delete from accounting_period_balances where period_id = '{closed}'"),
            set_purge_flag(""),
        ];
        assert_db_refuses(
            attack(&mut ctx.db, &statements).await,
            "certificate rows deleted under a flag cleared before commit",
            "only a whole ledger is purged",
        );

        assert_eq!(2, ctx.count(&format!("accounting_period_balances where period_id = '{closed}'")).await);
        assert_eq!(100, ctx.bal("1100").await);
    }

    async fn close_and_reopen_records_are_written_by_their_transitions_only(mut ctx: Ctx) {
        let actor = ctx.customer.clone();
        ctx.accounting.soft_close_period(&mut ctx.db, &ctx.ledger, "2026-01", Some(&actor)).await.unwrap();
        let january = period_id(&mut ctx, "2026-01").await;
        let february = period(&mut ctx, "2026-02").await.id;

        for (what, id, set, reason) in [
            ("soft closer rewritten", &january, "soft_closed_by_id = 'someone-else'", "keeps its soft-close record"),
            (
                "soft close erased by a reopen",
                &january,
                "status = 'open', soft_closed_at = null",
                "keeps its soft-close record",
            ),
            ("reopen invented", &february, "reopened_at = '2020-01-01'", "keeps its reopen record"),
            (
                "closer of an open period",
                &february,
                "closed_by_id = '1', closed_by_type = 'user'",
                "has no closer",
            ),
        ] {
            let change = format!("update accounting_periods set {set} where id = '{id}'");
            assert_db_refuses(ctx.db.try_exec(change).await, what, reason);
        }

        // Each transition stamps the database clock, whatever the writer sent.
        ctx.db.exec(format!(
            "update accounting_periods set status = 'soft_closed', soft_closed_at = '2001-01-01 00:00:00' \
             where id = '{february}'"
        )).await;
        ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        for stamp in [
            format!("select soft_closed_at from accounting_periods where id = '{february}'"),
            format!("select closed_at from accounting_periods where id = '{january}'"),
            "select created_at from accounting_entries where source_id = 'S1'".into(),
        ] {
            let age = format!("select abs(extract(epoch from now() at time zone 'UTC' - ({stamp})))::int");
            assert!(ctx.db.int(age).await < 60, "{stamp}");
        }
    }

    async fn a_raw_transition_is_not_credited_to_the_previous_actor(mut ctx: Ctx) {
        ctx.start_books_on("2026-02-01").await;
        let (alice, bob) = (ctx.customer.clone(), Reference::new("customer", 2));
        let (accounting, ledger) = (ctx.accounting.clone(), ctx.ledger.clone());
        accounting.soft_close_period(&mut ctx.db, &ledger, "2026-02", Some(&alice)).await.unwrap();
        accounting.reopen_period(&mut ctx.db, &ledger, "2026-02", Some(&bob)).await.unwrap();
        let id = period_id(&mut ctx, "2026-02").await;

        ctx.db.exec(format!("update accounting_periods set status = 'soft_closed' where id = '{id}'")).await;
        assert_eq!(None, period(&mut ctx, "2026-02").await.soft_closed_by);
        ctx.db.exec(format!("update accounting_periods set status = 'open' where id = '{id}'")).await;
        assert_eq!(None, period(&mut ctx, "2026-02").await.reopened_by);

        // The same actor acting again through the crate is still recorded.
        accounting.soft_close_period(&mut ctx.db, &ledger, "2026-02", Some(&alice)).await.unwrap();
        accounting.reopen_period(&mut ctx.db, &ledger, "2026-02", Some(&alice)).await.unwrap();
        accounting.soft_close_period(&mut ctx.db, &ledger, "2026-02", Some(&alice)).await.unwrap();
        let february = period(&mut ctx, "2026-02").await;
        assert_eq!((Some(&alice), Some(&alice)), (february.soft_closed_by.as_ref(), february.reopened_by.as_ref()));
    }

    async fn accounts_are_never_deleted_and_a_moved_subtree_counts_toward_the_depth_limit(mut ctx: Ctx) {
        let delete = format!("delete from accounting_accounts where id = {}", account_id(&ctx.ledger, "2300"));
        assert_db_refuses(ctx.db.try_exec(delete).await, "delete an unused account", "never deleted");

        let group = |code: String| ChartAccount::new(code, "g", AccountType::Asset).group();
        let mut chart = vec![group("G1".into()).parent("1000"), group("X0".into())];
        chart.extend((2..=59).map(|i| group(format!("G{i}")).parent(format!("G{}", i - 1))));
        chart.extend((1..=10).map(|i| group(format!("X{i}")).parent(format!("X{}", i - 1))));
        ctx.seed(&chart).await;
        let under = |code: &str| {
            format!(
                "update accounting_accounts set parent_id = {} where id = {}",
                account_id(&ctx.ledger, code),
                account_id(&ctx.ledger, "X0")
            )
        };
        let (too_deep, deep_enough) = (under("G59"), under("G53"));
        assert_db_refuses(ctx.db.try_exec(too_deep).await, "subtree past 64 levels", "at most 64 levels deep");
        ctx.db.exec(deep_enough).await;
    }

    async fn a_purge_waits_for_an_open_posting_and_erases_it_too(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        // A posting in flight: it holds the ledger FOR SHARE until it commits.
        let mut posting = vec![format!("select 1 from accounting_ledgers where id = '{}' for share", ctx.ledger.id)];
        posting.extend(raw_pair(&ctx.ledger, "1100", "4000", &[], &[]));
        let worker = hold_in_another_process(&ctx.db, posting).await;

        let purge = ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await;
        worker.await.unwrap();
        purge.unwrap();
        assert_eq!(0, ctx.entry_count().await);
        assert_eq!(0, ctx.count("accounting_ledgers").await);
    }

    async fn certificate_writes_wait_for_a_close_in_flight(mut ctx: Ctx) {
        ctx.post(&sale("S1", 300, "2026-02-10")).await.unwrap();
        let february = period(&mut ctx, "2026-02").await.id;
        let row = certificate_row(&ctx.ledger, &february, "1100", "x:1", 1, &[]);
        ctx.db.exec(row.clone()).await; // a stray row, as a raw writer could leave
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        // A close updates the period row (FOR NO KEY UPDATE), as below.
        tx.exec(format!("select 1 from accounting_periods where id = '{february}' for no key update")).await;
        assert!(has_to_wait(&mut other, &format!("{row} on conflict do nothing")).await, "insert");
        let delete = format!("delete from accounting_period_balances where period_id = '{february}'");
        assert!(has_to_wait(&mut other, &delete).await, "delete");
    }

    async fn a_raw_soft_close_waits_for_an_open_posting(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-02-10")).await.unwrap();
        assert!(has_to_wait(&mut other, &raw_soft_close(&march)).await);
    }

    async fn a_raw_reopen_waits_for_a_close_in_flight(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let january = ctx.soft_close("2026-01").await.unwrap().id;
        let mut other = impatient(&ctx.db).await;

        let mut tx = ctx.db.begin().await;
        // A hard close of a later period holds the ledger until it commits.
        tx.exec(format!("select 1 from accounting_ledgers where id = '{}' for update", ctx.ledger.id)).await;
        let reopen = format!("update accounting_periods set status = 'open' where id = '{january}'");
        assert!(has_to_wait(&mut other, &reopen).await);
    }

    async fn guard_functions_ignore_tables_that_shadow_theirs(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let january = ctx.hard_close("2026-01").await.unwrap().id;
        let schema = ctx.db.value("select current_schema()").await;

        // A temporary table comes first in a search_path that does not name pg_temp.
        let statements = [
            format!("create temporary table accounting_periods (like {schema}.accounting_periods) on commit drop"),
            raw_entry(&ctx.ledger, &ulid(), "2026-01-12", 1, &[("period_id", &quoted(&january))]),
        ];
        assert_db_refuses(
            attack(&mut ctx.db, &statements).await,
            "entry behind a close, periods shadowed",
            "inside a closed period",
        );
    }

    async fn the_migrations_roll_back_and_apply_again(mut db: TestDb) {
        // An application's own function with this prefix is not the crate's to change.
        db.exec("create function accounting_of_the_app() returns int language sql as 'select 1'").await;
        let functions = "select count(*) from pg_proc where pronamespace = current_schema()::regnamespace \
                         and proname like 'accounting\\_%' and proname <> 'accounting_of_the_app'";
        let relations = "select count(*) from pg_class where relnamespace = current_schema()::regnamespace \
                         and relname like 'accounting\\_%'";
        assert_eq!(0, db.int(functions).await);

        // The crate has no call that drops the schema: a rollback of the transaction that installed it is the only way
        // back.
        let mut tx = db.begin().await;
        assert!(install(&mut tx).await.unwrap());
        assert!(tx.int(functions).await > 0);
        tx.rollback().await;
        assert_eq!((0, 0), (db.int(functions).await, db.int(relations).await));

        assert!(install(&mut db).await.unwrap());
        assert!(db.int(functions).await > 0);
        let schema = db.value("select current_schema()").await;
        let config = |name: &str| {
            format!(
                "select array_to_string(proconfig, ',') from pg_proc \
                 where proname = '{name}' and pronamespace = current_schema()::regnamespace"
            )
        };
        let pinned = db.value(config("accounting_periods_guard")).await;
        assert!(pinned.contains(&format!("search_path=pg_catalog, {schema}, pg_temp")), "{pinned}");
        assert_eq!("null", db.value(config("accounting_of_the_app")).await);
    }

    async fn a_repeatable_read_posting_behind_a_later_hard_close_fails_to_serialize(mut ctx: Ctx) {
        ctx.accounting.config_mut().sequential_close = false;
        period(&mut ctx, "2026-01").await;
        period(&mut ctx, "2026-02").await;
        let mut other = impatient(&ctx.db).await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        // The close only locks the ledger and updates another period's row.
        ctx.accounting.hard_close_period(&mut other, &ctx.ledger, "2026-02", None).await.unwrap();
        let posting = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-01-20")).await;
        assert_serialization_failure(posting, "posted behind a hard close committed after the snapshot");
    }

    async fn a_repeatable_read_posting_behind_a_later_raw_soft_close_fails_to_serialize(mut ctx: Ctx) {
        period(&mut ctx, "2026-01").await;
        let february = period(&mut ctx, "2026-02").await.id;
        let mut other = patient(&ctx.db).await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        other.exec(raw_soft_close(&february)).await;
        // The trigger only: the check of the crate reads the stale snapshot.
        let result = tx.try_exec(raw_entry(&ctx.ledger, &ulid(), "2026-01-20", 1, &[])).await;
        let error = result.expect_err("an ordinary entry went in behind a soft close committed after the snapshot");
        assert_eq!("40001", sqlstate(&error), "{error}");
    }

    async fn account_rules_and_ledger_identity_change_under_read_committed_only(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        let vat = ctx.account("2300").await;
        let mut other = patient(&ctx.db).await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        // The first posting to 2300 and the ledger's first entry commit after the snapshot.
        attack(&mut other, &raw_pair(&ctx.ledger, "1100", "2300", &[], &[])).await.unwrap();
        let contra = format!("update accounting_accounts set contra = true where id = '{}'", vat.id);
        let result = tx.try_exec(contra).await;
        assert_db_refuses(result, "rules changed under REPEATABLE READ", "under READ COMMITTED");
        tx.rollback().await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let account = ctx.accounting.update_account(&mut tx, &vat, &AccountChange::new().contra(true)).await;
        assert_refused!(account, Configuration, "READ COMMITTED");
        tx.rollback().await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let later = LedgerChange::new().starts_on(day("2026-04-01"));
        let ledger = ctx.accounting.update_ledger(&mut tx, &ctx.ledger, &later).await;
        assert_refused!(ledger, Configuration, "READ COMMITTED");
        tx.rollback().await;
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let raw = format!("update accounting_ledgers set starts_on = '2026-04-01' where id = '{}'", ctx.ledger.id);
        assert_db_refuses(tx.try_exec(raw).await, "raw ledger", "under READ COMMITTED");
        tx.rollback().await;

        assert!(!ctx.account("2300").await.rules.contra);
    }

    async fn a_period_is_created_under_read_committed_only(mut ctx: Ctx) {
        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        // Its overlap check would miss a period committed after the snapshot.
        let posting = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-02-10")).await;
        assert_refused!(posting, Configuration, "READ COMMITTED");
        tx.rollback().await;

        let mut tx = begin_repeatable_read(&mut ctx.db).await;
        let raw = raw_period(&ctx.ledger, "2027-01", "2027-01-01", "2027-02-01", &[]);
        assert_db_refuses(tx.try_exec(raw).await, "raw period under REPEATABLE READ", "under READ COMMITTED");
    }

    async fn an_entry_records_the_time_it_was_written_not_its_transaction_start(mut ctx: Ctx) {
        let mut tx = ctx.db.begin().await;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let entry = ctx.accounting.post(&mut tx, &ctx.ledger, &sale("S1", 100, "2026-03-10")).await.unwrap();
        // now() is when the transaction started.
        let waited = tx.value(format!(
            "select created_at - (now() at time zone 'UTC') >= interval '1.5 seconds' \
             from accounting_entries where id = '{}'",
            entry.id
        )).await;
        assert_eq!("t", waited);
    }

    async fn recorded_times_keep_microseconds_so_later_numbers_get_later_times(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        for (table, column) in [
            ("accounting_entries", "created_at"),
            ("accounting_periods", "soft_closed_at"),
            ("accounting_periods", "reopened_at"),
            ("accounting_periods", "closed_at"),
            ("accounting_periods", "created_at"),
        ] {
            let kind = ctx.db.value(format!(
                "select format_type(atttypid, atttypmod) from pg_attribute \
                 where attrelid = '{table}'::regclass and attname = '{column}'"
            )).await;
            assert_eq!("timestamp(6) without time zone", kind, "{table}.{column}");
        }
        let (mut numbers, mut times) = (Vec::new(), Vec::new());
        for i in 1..=3 {
            let entry = ctx.post(&sale(&format!("S{i}"), 100, "2026-03-10")).await.unwrap();
            numbers.push(entry.number.unwrap());
            times.push(entry.created_at);
        }
        assert_eq!(["JE-2026-000001", "JE-2026-000002", "JE-2026-000003"], numbers[..]);
        assert!(times[0] < times[1] && times[1] < times[2], "{times:?}");
    }

    async fn every_guard_function_pins_its_search_path(mut ctx: Ctx) {
        // Found by name, not from a list: a function added later is covered too.
        let functions = "from pg_proc where pronamespace = current_schema()::regnamespace \
                         and proname like 'accounting\\_%'";
        let unpinned = ctx.db.column(format!(
            "select proname {functions} and not coalesce(array_to_string(proconfig, ',') \
             like '%search_path=pg_catalog, ' || current_schema() || ', pg_temp%', false)"
        )).await;
        assert_eq!([""; 0], unpinned[..]);
        assert!(ctx.db.int(format!("select count(*) {functions}")).await >= 15);
    }

    async fn ledger_settings_are_guarded_by_the_database_too(mut ctx: Ctx) {
        let id = ctx.ledger.id.clone();
        let change = |set: &str| format!("update accounting_ledgers set {set} where id = '{id}'");
        ctx.db.exec(change("exchange_account = '7900', fiscal_year_start_month = 4")).await; // nothing used yet
        ctx.db.exec(change("fiscal_year_start_month = 1")).await;
        ctx.ledger = ctx.accounting.ledger(&mut ctx.db, &id).await.unwrap().unwrap();
        ctx.seed(&[usdt_wallet(), exchange()]).await;
        let buy = draft("fx", "1", "buy", "2026-02-10", "Buy USDT")
            .increase(Line::new("1150", 1_000_000).currency("USDT").base_amount(100))
            .and_then(|d| d.decrease(("1100", 100)))
            .unwrap();
        ctx.post(&buy).await.unwrap();
        ctx.db.exec(change("starts_on = '2025-06-01'")).await; // earlier: allowed
        ctx.db.exec(change("starts_on = '2026-01-01'")).await;

        for (what, set, reason) in [
            ("start past an entry", "starts_on = '2026-02-11'", "never past an entry"),
            ("fiscal year start", "fiscal_year_start_month = 4", "keeps its calendar"),
            ("calendar", "calendar = 'Other\\Calendar'", "keeps its calendar"),
            ("used exchange account", "exchange_account = '7950'", "stays the exchange account"),
        ] {
            assert_db_refuses(ctx.db.try_exec(change(set)).await, what, reason);
        }
        ctx.hard_close("2026-01").await.unwrap();
        let start = ctx.db.try_exec(change("starts_on = '2025-06-01'")).await;
        assert_db_refuses(start, "start after a hard close", "never past an entry");
    }

    async fn never_negative_turns_on_after_use_but_not_off(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.seed(&[exchange()]).await;
        let set = |ctx: &Ctx, code: &str, on: bool| {
            format!("update accounting_accounts set never_negative = {on} where id = {}", account_id(&ctx.ledger, code))
        };
        let (cash_on, cash_off) = (set(&ctx, "1100", true), set(&ctx, "1100", false));
        let exchange_on = set(&ctx, "7900", true);

        assert_eq!(1, ctx.db.exec(cash_on).await);
        assert_db_refuses(ctx.db.try_exec(cash_off).await, "never_negative turned off", "posting rules are fixed");

        let cash_exchanges =
            format!("update accounting_ledgers set exchange_account = '1100' where id = '{}'", ctx.ledger.id);
        assert_db_refuses(
            ctx.db.try_exec(cash_exchanges).await,
            "used account as exchange account",
            "only an unused account",
        );
        ctx.use_exchange_account(Some("7900")).await;
        assert_db_refuses(
            ctx.db.try_exec(exchange_on).await,
            "never_negative on the exchange account",
            "never never_negative",
        );
    }

    async fn preparing_periods_waits_for_the_ledger_before_the_period_lock(mut ctx: Ctx) {
        let mut other = impatient(&ctx.db).await;
        // A close holds the ledger, then creates a period (the period lock).
        let mut tx = ctx.db.begin().await;
        tx.exec(format!("select 1 from accounting_ledgers where id = '{}' for update", ctx.ledger.id)).await;
        ctx.accounting.prepare_periods(&mut tx, &ctx.ledger, day("2026-02-01"), day("2026-02-01")).await.unwrap();

        // Taking the period lock first, then waiting for the ledger, would deadlock with it.
        let result =
            ctx.accounting.prepare_periods(&mut other, &ctx.ledger, day("2026-05-01"), day("2026-06-30")).await;
        let Err(Error::Database(sqlx::Error::Database(e))) = result else { panic!("{result:?}") };
        assert_eq!(Some(WAITED), e.code().as_deref());
        // PostgreSQL says in which row or function it waited.
        let context = e.downcast_ref::<sqlx::postgres::PgDatabaseError>().r#where().unwrap_or_default().to_owned();
        assert!(!context.contains("accounting_periods_guard"), "{context}");
    }

    async fn verify_finds_breaches_planted_past_the_triggers(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.start_books_on("2026-02-01").await;
        ctx.post(&sale("S1", 300, "2026-02-10")).await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();
        ctx.post(&sale("S2", 100, "2026-03-10")).await.unwrap();
        let original = ctx.post(&sale("S3", 50, "2026-03-11")).await.unwrap();
        let reversal = ctx.reverse(&original, "typo").await.unwrap();

        // A superuser session with triggers off, as SECURITY.md warns about.
        attack(&mut ctx.db, &[
            "set local session_replication_role = replica".into(),
            "update accounting_transfers set amount = 200, base_amount = 200 where entry_date = '2026-02-10'".into(),
            "update accounting_entries set number = 'JE-2026-000009' where number = 'JE-2026-000002'".into(),
            format!("update accounting_transfers set amount = 40, base_amount = 40 where entry_id = '{}'", reversal.id),
            format!("update accounting_ledgers set starts_on = '2026-03-01' where id = '{}'", ctx.ledger.id),
        ]).await.unwrap();

        let found = ctx.breaches().await;
        for expected in [
            "closed_periods_unchanged: closed period 2026-02 changed since its close".into(),
            "numbers_are_gapless: JE-2026-* has 4 entries numbered 1..9 for 4 issued numbers".into(),
            format!("reversals_mirror_originals: reversal {} is not the mirror of its original", reversal.id),
        ] {
            assert!(found.contains(&expected), "{expected}\n{found:#?}");
        }
        assert!(found.iter().any(|breach| breach.starts_with("entries_within_their_period: ")), "{found:#?}");
    }
}

// ---- Guards that the PHP tests do not reach alone -------------------------------------------------------------------

postgres_tests! {
    async fn a_raw_entry_waits_for_a_close_that_locked_only_its_period(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let entry = raw_entry(&ctx.ledger, &ulid(), "2026-03-10", 1, &[]);
        let mut other = impatient(&ctx.db).await;
        assert!(!has_to_wait(&mut other, &entry).await);

        let mut tx = ctx.db.begin().await;
        // As the update of a close locks it. The insert's foreign key passes this lock, so only the trigger can wait.
        tx.exec(format!("select 1 from accounting_periods where id = '{march}' for no key update")).await;
        assert!(has_to_wait(&mut other, &entry).await);
    }

    async fn a_raw_transfer_waits_for_a_change_of_either_account(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        let pair = raw_pair(&ctx.ledger, "1100", "4000", &[], &[]).join("; ");
        let mut other = impatient(&ctx.db).await;
        assert!(!has_to_wait(&mut other, &pair).await);

        for code in ["1100", "4000"] {
            let mut tx = ctx.db.begin().await;
            // As the update of its rules locks it. The insert's foreign key passes this lock.
            let account = account_id(&ctx.ledger, code);
            tx.exec(format!("select 1 from accounting_accounts where id = {account} for no key update")).await;
            assert!(has_to_wait(&mut other, &pair).await, "{code}");
            tx.rollback().await;
        }
    }

    async fn a_transfer_is_refused_once_the_period_of_its_entry_closed(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let pair = raw_pair(&ctx.ledger, "1100", "4000", &[], &[]);

        let mut tx = ctx.db.begin().await;
        tx.exec(&pair[0]).await;
        // The entry has no transfer yet, so a certificate without rows matches.
        tx.exec(raw_close(&march, 1)).await;
        assert_db_refuses(tx.try_exec(&pair[1]).await, "behind the close", "is inside a closed period");
    }

    async fn account_rules_are_enforced_on_the_credit_side_too(mut ctx: Ctx) {
        ctx.seed(&[usdt_wallet()]).await;
        period(&mut ctx, "2026-03").await;
        let party: Columns<'_> = &[("credit_party_type", "'x'"), ("credit_party_id", "'1'")];
        for (credit, other, reason) in [
            ("1100", party, "takes no party"),
            ("1200", &[], "needs a party"),
            ("1000", &[], "is a group account"),
            ("1150", &[], "only takes USDT"),
        ] {
            let rows = raw_pair(&ctx.ledger, "5000", credit, &[], other);
            assert_db_refuses(attack(&mut ctx.db, &rows).await, credit, reason);
        }
    }

    async fn an_account_used_on_one_side_only_is_in_use(mut ctx: Ctx) {
        period(&mut ctx, "2026-03").await;
        attack(&mut ctx.db, &raw_pair(&ctx.ledger, "1100", "4000", &[], &[])).await.unwrap();
        let exchange_through = |ledger: &Ledger, code: &str| {
            format!("update accounting_ledgers set exchange_account = {code} where id = '{}'", ledger.id)
        };

        for code in ["1100", "4000"] {
            let account = account_id(&ctx.ledger, code);
            let rules = format!("update accounting_accounts set contra = true where id = {account}");
            assert_db_refuses(ctx.db.try_exec(rules).await, code, "posting rules are fixed");
            let chosen = exchange_through(&ctx.ledger, &quoted(code));
            assert_db_refuses(ctx.db.try_exec(chosen).await, code, "only an unused account");

            // Books whose exchange account it is.
            let other = ctx.other_ledger(code, "UTC").await;
            let march = day("2026-03-01");
            ctx.accounting.prepare_periods(&mut ctx.db, &other, march, march).await.unwrap();
            ctx.db.exec(exchange_through(&other, &quoted(code))).await;
            attack(&mut ctx.db, &raw_pair(&other, "1100", "4000", &[], &[])).await.unwrap();
            let left = ctx.db.try_exec(exchange_through(&other, "null")).await;
            assert_db_refuses(left, code, "stays the exchange account");
        }
    }

    async fn a_new_account_has_at_most_64_ancestors(mut ctx: Ctx) {
        ctx.db.exec(raw_account(&ctx.ledger, "D0", &[("is_postable", "false")])).await;
        let below = |parent: u32| {
            let parent_id = account_id(&ctx.ledger, &format!("D{parent}"));
            raw_account(&ctx.ledger, &format!("D{}", parent + 1), &[
                ("is_postable", "false"),
                ("parent_id", &parent_id),
            ])
        };
        for parent in 0..64 {
            ctx.db.exec(below(parent)).await;
        }
        assert_db_refuses(ctx.db.try_exec(below(64)).await, "65 ancestors", "at most 64 levels deep");
    }

    async fn a_child_sees_that_its_parent_became_postable_while_it_waited(mut ctx: Ctx) {
        ctx.db.exec(raw_account(&ctx.ledger, "8000", &[("is_postable", "false")])).await;
        let parent = account_id(&ctx.ledger, "8000");
        let postable = format!("update accounting_accounts set is_postable = true where id = {parent}");
        let worker = hold_in_another_process(&ctx.db, vec![postable]).await;

        let child = ctx.db.try_exec(raw_account(&ctx.ledger, "8100", &[("parent_id", &parent)])).await;
        worker.await.unwrap();
        assert_db_refuses(child, "a child of a postable account", "a parent must be a group account");
    }

    async fn an_entry_in_the_period_of_another_ledger_is_refused(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let march = day("2026-03-01");
        ctx.accounting.prepare_periods(&mut ctx.db, &other, march, march).await.unwrap();
        let theirs = ctx.accounting.period(&mut ctx.db, &other, "2026-03").await.unwrap().unwrap().id;

        let entry = raw_entry(&ctx.ledger, &ulid(), "2026-03-10", 1, &[("period_id", &quoted(&theirs))]);
        assert_db_refuses(ctx.db.try_exec(entry).await, "their period", "does not belong to ledger");
    }

    async fn the_purge_flag_frees_no_kind_of_row_on_its_own(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap().id;
        next_invoice(&mut ctx).await;
        // One was never soft-closed, the other is not closed for good.
        let january = ctx.hard_close("2026-01").await.unwrap().id;
        let february = ctx.soft_close("2026-02").await.unwrap().id;
        // An entry goes without its transfers only where they are gone already: damage, planted with the triggers off.
        let damaged = ctx.post(&sale("S2", 100, "2026-03-10")).await.unwrap().id;
        attack(&mut ctx.db, &[
            "set local session_replication_role = replica".into(),
            format!("delete from accounting_transfers where entry_id = '{damaged}'"),
        ]).await.unwrap();

        for (table, rows) in [
            ("accounting_transfers", format!("entry_id = '{entry}'")),
            ("accounting_entries", format!("id = '{damaged}'")),
            ("accounting_sequences", "series = 'INV'".into()),
            ("accounting_periods", format!("id = '{january}'")),
            ("accounting_periods", format!("id = '{february}'")),
        ] {
            let statements = [set_purge_flag(&ctx.ledger.id), format!("delete from {table} where {rows}")];
            let result = attack(&mut ctx.db, &statements).await;
            assert_db_refuses(result, table, &format!("rows of {table} were deleted while ledger"));
        }
        ctx.reopen("2026-02").await.unwrap();
        let reopened = format!("delete from accounting_periods where id = '{february}'");
        let result = attack(&mut ctx.db, &[set_purge_flag(&ctx.ledger.id), reopened]).await;
        assert_db_refuses(result, "a reopened period", "rows of accounting_periods were deleted while ledger");
    }

    async fn a_purge_refuses_new_entries_transfers_and_certificate_rows(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let (pair, flag) = (raw_pair(&ctx.ledger, "1100", "4000", &[], &[]), set_purge_flag(&ctx.ledger.id));
        let certificate = certificate_row(&ctx.ledger, &march, "1100", "", 1, &[]);
        for (what, statements) in [
            ("entry", vec![&flag, &pair[0]]),
            ("transfer", vec![&pair[0], &flag, &pair[1]]),
            ("certificate row", vec![&flag, &certificate]),
        ] {
            assert_db_refuses(attack(&mut ctx.db, &statements).await, what, "being purged");
        }
    }

    async fn raw_values_out_of_range_are_refused(mut ctx: Ctx) {
        let march = period(&mut ctx, "2026-03").await.id;
        let currency = |other| insert("accounting_currencies", &[("code", "'GBP'"), ("decimals", "2")], other);
        let in_march = |set: &str| format!("update accounting_periods set {set} where id = '{march}'");
        let certificate = |other| certificate_row(&ctx.ledger, &march, "1100", "", 1, other);
        for (what, sql, reason) in [
            ("a currency in lower case", currency(&[("code", "'gbp'")]), "currencies_code_check"),
            ("a currency of one letter", currency(&[("code", "'G'")]), "currencies_code_check"),
            ("a currency of nine decimals", currency(&[("decimals", "9")]), "currencies_decimals_check"),
            ("an unknown type", raw_account(&ctx.ledger, "9000", &[("type", "'income'")]), "accounts_type_check"),
            ("an unknown rule", raw_account(&ctx.ledger, "9000", &[("parties", "'some'")]), "accounts_parties_check"),
            (
                "a counter at zero",
                insert("accounting_sequences", &[
                    ("ledger_id", &quoted(&ctx.ledger.id)),
                    ("series", "'INV'"),
                    ("scope", "'2026'"),
                    ("next_value", "0"),
                ], &[]),
                "sequences_next_value_check",
            ),
            (
                "a period without a day",
                raw_period(&ctx.ledger, "2027-01", "2027-01-01", "2027-01-01", &[]),
                "periods_range_check",
            ),
            (
                "a lock version below zero",
                insert("accounting_balance_locks", &[
                    ("account_id", &account_id(&ctx.ledger, "1100")),
                    ("currency", "'USD'"),
                    ("version", "-1"),
                ], &[]),
                "balance_locks_version_check",
            ),
            ("a negative debit", certificate(&[("base_debit", "-1")]), "period_balances_base_check"),
            ("a negative credit", certificate(&[("base_credit", "-1")]), "period_balances_base_check"),
            ("an open period with a close time", in_march("closed_at = now()"), "periods_closed_check"),
            ("an entry count below zero", in_march("entry_count = -1"), "periods_entry_count_check"),
            ("an open period with a checksum", in_march(&format!("checksum = {NO_CHECKSUM}")), "periods_closed_check"),
            ("a close without a checksum", in_march("status = 'closed', entry_count = 0"), "periods_closed_check"),
        ] {
            assert_db_refuses(ctx.db.try_exec(sql).await, what, reason);
        }
    }

    async fn the_reversal_columns_of_an_entry_agree(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let reversal = quoted(&ctx.reverse(&entry, "typo").await.unwrap().id);
        let standing = quoted(&ctx.post(&sale("S2", 10_000, "2026-03-10")).await.unwrap().id);

        for (what, reverses, is_reversal, reversed_is_reversal) in [
            // Honest about it, so the foreign key finds the entry.
            ("a reversal of a reversal", &*reversal, "true", "true"),
            ("a reversal that is not marked as one", &standing, "false", "false"),
            ("an ordinary entry that names another", &standing, "false", "null"),
            ("a reversal of nothing", "null", "true", "null"),
            ("a reversal of nothing, which was none", "null", "true", "false"),
            ("an ordinary entry that reverses none", "null", "false", "false"),
        ] {
            let columns = [
                ("reverses_entry_id", reverses),
                ("is_reversal", is_reversal),
                ("reversed_is_reversal", reversed_is_reversal),
            ];
            let rows = raw_pair(&ctx.ledger, "4000", "1100", &columns, &[]);
            assert_db_refuses(attack(&mut ctx.db, &rows).await, what, "accounting_entries_reversal_check");
        }
    }
}

/// A user's 1.00 USD held for a payout: the payout, and the id of the entry that placed the hold.
async fn held_payout(ctx: &mut Ctx) -> (Reference, String) {
    let pending = ChartAccount::new("2160", "Pending", AccountType::Liability).parties(PartyRule::Required);
    ctx.seed(&[wallets(), pending]).await;
    let (user, payout) = (ctx.customer.clone(), Reference::new("payout", 1));
    ctx.post(&deposit("1", 100, &user)).await.unwrap();
    let hold = NewHold::new("2150", "2160", 100).party(&user);
    let placed = ctx.accounting.holds(&ctx.ledger).place(&mut ctx.db, &payout, &hold).await.unwrap();
    (payout, placed.id)
}

fn raw_account(ledger: &Ledger, code: &str, other: Columns<'_>) -> String {
    let row = [
        ("id", &*quoted(&ulid())),
        ("ledger_id", &quoted(&ledger.id)),
        ("code", &quoted(code)),
        ("name", "'x'"),
        ("type", "'asset'"),
    ];
    insert("accounting_accounts", &row, other)
}

/// A certificate row in USD.
fn certificate_row(
    ledger: &Ledger,
    period: &str,
    account: &str,
    party_key: &str,
    net: i64,
    other: Columns<'_>,
) -> String {
    let row = [
        ("period_id", &*quoted(period)),
        ("account_id", &account_id(ledger, account)),
        ("currency", "'USD'"),
        ("party_key", &quoted(party_key)),
        ("net_amount", &net.to_string()),
        ("base_debit", &net.max(0).to_string()),
        ("base_credit", &(-net).max(0).to_string()),
    ];
    insert("accounting_period_balances", &row, other)
}

fn raw_close(period: &str, entries: i64) -> String {
    format!(
        "update accounting_periods set status = 'closed', checksum = {NO_CHECKSUM}, entry_count = {entries}, \
         closed_at = now() where id = '{period}'"
    )
}

fn raw_soft_close(period: &str) -> String {
    format!("update accounting_periods set status = 'soft_closed', soft_closed_at = now() where id = '{period}'")
}

/// The id of a period that has a row, whatever its state.
async fn period_id(ctx: &mut Ctx, key: &str) -> String {
    ctx.accounting.period(&mut ctx.db, &ctx.ledger, key).await.unwrap().unwrap().id
}

async fn next_invoice(ctx: &mut Ctx) -> i64 {
    let mut tx = ctx.db.begin().await;
    let number = ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", "2026").await.unwrap();
    tx.commit().await.unwrap();
    number
}

/// Where the first statement is that contains every one of `texts`.
fn position(statements: &[String], texts: &[&str]) -> usize {
    statements
        .iter()
        .position(|sql| texts.iter().all(|text| sql.contains(text)))
        .unwrap_or_else(|| panic!("no statement contains {texts:?}: {statements:#?}"))
}
