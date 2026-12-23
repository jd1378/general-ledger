//! What `verify()` finds, and what it must not hide.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft, sale, sqlite_tests};
use general_ledger::{
    AccountType, Breach, ChartAccount, CheckFuture, Conn, Entry, Invariant, InvariantReport, Ledger, Line, NewLedger,
    PartyRule, Reference, Severity,
};

async fn verify(ctx: &mut Ctx) -> InvariantReport {
    ctx.accounting.verify(&mut ctx.db, None).await.unwrap()
}

fn names(report: &InvariantReport) -> Vec<&str> {
    report.breaches.iter().map(|b| b.invariant.as_str()).collect()
}

fn messages(report: &InvariantReport) -> Vec<&str> {
    report.breaches.iter().map(|b| b.message.as_str()).collect()
}

/// "invariant: message" of each breach.
fn findings(report: &InvariantReport) -> Vec<String> {
    report.breaches.iter().map(|b| format!("{}: {}", b.invariant, b.message)).collect()
}

/// How many findings start with `prefix`.
fn count(findings: &[String], prefix: &str) -> usize {
    findings.iter().filter(|f| f.starts_with(prefix)).count()
}

/// An id no generated one can be.
fn raw_id(n: u32) -> String {
    format!("01raw{n:021}")
}

async fn account_id(ctx: &mut Ctx, code: &str) -> String {
    ctx.accounting.account(&mut ctx.db, &ctx.ledger, code).await.unwrap().id
}

/// A transfer written around the crate: `changed` replaces columns of a good row of 1 USD from cash to expenses.
async fn transfer_sql(ctx: &mut Ctx, entry_id: &str, seq: i64, changed: &[(&str, &str)]) -> String {
    let (expenses, cash) = (account_id(ctx, "5000").await, account_id(ctx, "1100").await);
    let seq = seq.to_string();
    let mut row = vec![
        ("entry_id", entry_id),
        ("ledger_id", &ctx.ledger.id),
        ("entry_date", "2026-03-10"),
        ("seq", &seq),
        ("debit_account_id", &expenses),
        ("credit_account_id", &cash),
        ("currency", "USD"),
        ("base_currency", "USD"),
        ("amount", "1"),
        ("base_amount", "1"),
        ("kind", "normal"),
    ];
    for (column, value) in changed {
        row.retain(|(name, _)| name != column);
        row.push((column, value));
    }
    insert_sql("accounting_transfers", &row)
}

/// An entry written around the crate. `extra` adds columns, or replaces them.
fn entry_sql(ctx: &Ctx, id: &str, period_id: &str, transfer_count: i64, extra: &[(&str, &str)]) -> String {
    let (count, fingerprint) = (transfer_count.to_string(), "0".repeat(64));
    let mut row = vec![
        ("id", id),
        ("ledger_id", &ctx.ledger.id),
        ("period_id", period_id),
        ("entry_date", "2026-03-10"),
        ("description", "raw"),
        ("source_type", "raw"),
        ("source_id", "1"),
        ("purpose", "raw"),
        ("fingerprint", &fingerprint),
        ("transfer_count", &count),
        ("created_at", "2026-03-15 10:00:00"),
    ];
    for (column, value) in extra {
        row.retain(|(name, _)| name != column);
        row.push((column, value));
    }
    insert_sql("accounting_entries", &row)
}

fn insert_sql(table: &str, row: &[(&str, &str)]) -> String {
    let columns: Vec<&str> = row.iter().map(|(column, _)| *column).collect();
    let values: Vec<String> = row
        .iter()
        .map(|(_, value)| match *value {
            "true" | "false" => (*value).to_owned(),
            text => format!("'{text}'"),
        })
        .collect();
    format!("insert into {table} ({}) values ({})", columns.join(", "), values.join(", "))
}

fn period_sql(ledger: &Ledger, id: &str, key: &str, fiscal_year: &str, starts_on: &str, ends_before: &str) -> String {
    insert_sql(
        "accounting_periods",
        &[
            ("id", id),
            ("ledger_id", &ledger.id),
            ("key", key),
            ("fiscal_year", fiscal_year),
            ("starts_on", starts_on),
            ("ends_before", ends_before),
            ("status", "open"),
        ],
    )
}

/// A deposit of a customer that is reversed after the money was withdrawn: allowed, and someone must settle it.
async fn charge_back_a_spent_deposit(ctx: &mut Ctx) {
    ctx.seed(&[ChartAccount::new("2150", "Wallets", AccountType::Liability)
        .parties(PartyRule::Required)
        .never_negative()])
        .await;
    let customer = ctx.customer.clone();
    let wallet = || Line::new("2150", 100).party(&customer);
    let deposit = draft("dep", "1", "deposit", "2026-03-10", "Deposit").increase(("1100", 100)).unwrap();
    let deposit = ctx.post(&deposit.increase(wallet()).unwrap()).await.unwrap();
    let withdrawal = draft("wd", "1", "withdraw", "2026-03-11", "Withdrawal").decrease(wallet()).unwrap();
    ctx.post(&withdrawal.decrease(("1100", 100)).unwrap()).await.unwrap();
    reverse(ctx, &deposit, "charged back").await;
}

async fn reverse(ctx: &mut Ctx, entry: &Entry, reason: &str) -> Entry {
    ctx.accounting.reverse(&mut ctx.db, &ctx.ledger, entry, reason, None, None).await.unwrap()
}

/// Refused for what the row says, not for how the statement is written.
fn assert_refused_by_the_schema<T: std::fmt::Debug>(stored: Result<T, sqlx::Error>, what: &str) {
    let error = stored.expect_err(what);
    let error = error.as_database_error().unwrap_or_else(|| panic!("{what}: {error}"));
    // On PostgreSQL also what a guard raises.
    let is_raised = error.code().is_some_and(|code| code == "P0001");
    assert!(error.is_foreign_key_violation() || is_raised, "{what}: {error}");
}

/// A check that cannot run.
struct NoSuchCheck;

impl Invariant for NoSuchCheck {
    fn name(&self) -> &str {
        "no_such_check"
    }

    fn check<'a>(&'a self, _: Conn<'a>, _: &'a Ledger, _: &'a mut Vec<Breach>) -> CheckFuture<'a> {
        Box::pin(async { Err("no such check".into()) })
    }
}

/// A domain check whose breaches take the default severity.
struct AlwaysBreached;

impl Invariant for AlwaysBreached {
    fn name(&self) -> &str {
        "always_breached"
    }

    fn check<'a>(&'a self, _: Conn<'a>, ledger: &'a Ledger, found: &'a mut Vec<Breach>) -> CheckFuture<'a> {
        Box::pin(async move {
            found.push(Breach::new(self.name(), &ledger.id, "planted"));
            Ok(())
        })
    }
}

/// Finds something, then sends a statement the database refuses.
struct FailsInTheDatabase;

impl Invariant for FailsInTheDatabase {
    fn name(&self) -> &str {
        "fails_in_the_database"
    }

    fn check<'a>(&'a self, conn: Conn<'a>, ledger: &'a Ledger, found: &'a mut Vec<Breach>) -> CheckFuture<'a> {
        Box::pin(async move {
            found.push(Breach::new(self.name(), &ledger.id, "found before the failure"));
            let sql = "select * from no_such_table";
            match conn {
                Conn::Postgres(c) => sqlx::query(sql).execute(c).await.map(drop)?,
                Conn::Sqlite(c) => sqlx::query(sql).execute(c).await.map(drop)?,
                _ => unreachable!(),
            }
            Ok(())
        })
    }
}

db_tests! {
    async fn a_healthy_ledger_passes_every_check(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        let duplicate = ctx.post(&sale("S2", 500, "2026-01-11")).await.unwrap();
        reverse(&mut ctx, &duplicate, "dup").await;
        ctx.accounting.hard_close_period(&mut ctx.db, &ctx.ledger, "2026-01", None).await.unwrap();
        ctx.post(&sale("S3", 700, "2026-03-10")).await.unwrap();

        let report = verify(&mut ctx).await;
        assert_eq!(Vec::<Breach>::new(), report.breaches);
        assert_eq!(0, report.exit_code());
    }

    async fn a_raw_write_that_bypasses_the_app_is_caught(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.accounting.hard_close_period(&mut ctx.db, &ctx.ledger, "2026-01", None).await.unwrap();

        let changed = [("entry_date", "2026-01-10"), ("amount", "999"), ("base_amount", "999")];
        let tamper = transfer_sql(&mut ctx, &entry.id, 2, &changed).await;
        if ctx.is_postgres() {
            // The database refuses it outright.
            ctx.db.try_exec(tamper).await.unwrap_err();
            return;
        }

        // SQLite has no guards: the invariants are the safety net.
        ctx.db.exec(tamper).await;
        let report = verify(&mut ctx).await;
        assert!(names(&report).contains(&"entries_well_formed"));
        assert!(names(&report).contains(&"closed_periods_unchanged"));
        assert_eq!(1, report.exit_code());
    }

    async fn one_account_between_two_party_types_is_not_malformed(mut ctx: Ctx) {
        ctx.seed(&[ChartAccount::new("2200", "Deposits", AccountType::Liability).parties(PartyRule::Optional)]).await;
        let (customer, invoice) = (ctx.customer.clone(), Reference::new("invoice", 1));
        assert_eq!(customer.id, invoice.id); // same id, other type

        let entry = draft("move", "1", "move", "2026-03-10", "Move")
            .increase(Line::new("2200", 100).party(&customer))
            .and_then(|d| d.decrease(Line::new("2200", 100).party(&invoice)))
            .unwrap();
        ctx.post(&entry).await.unwrap();

        assert_eq!(Vec::<Breach>::new(), verify(&mut ctx).await.breaches);
    }

    async fn a_period_key_the_calendar_rejects_is_a_breach_not_a_crash(mut ctx: Ctx) {
        ctx.db.exec(period_sql(&ctx.ledger, &raw_id(1), "2030-Q1", "2030", "2030-01-01", "2030-04-01")).await;

        let report = verify(&mut ctx).await;
        let mut names = names(&report);
        names.dedup();
        assert_eq!(vec!["entries_within_their_period"], names);
        assert!(report.breaches[0].message.contains("not a key of the calendar"));
    }

    async fn a_check_that_cannot_load_does_not_hide_the_others(mut ctx: Ctx) {
        ctx.accounting = ctx.accounting.clone().with_invariant(NoSuchCheck);

        let report = verify(&mut ctx).await;
        assert_eq!("no_such_check", report.breaches[0].invariant);
        assert!(report.breaches[0].message.starts_with("check failed"));
        assert_eq!(1, report.breaches.len());
        assert_eq!(3, report.exit_code());
    }

    /// Not in the PHP tests: a refused statement aborts a PostgreSQL transaction, and every check shares one.
    async fn a_statement_that_fails_in_a_check_leaves_the_other_checks_running(mut ctx: Ctx) {
        ctx.accounting = ctx.accounting.clone().with_invariant(FailsInTheDatabase).with_invariant(AlwaysBreached);
        let findings = |report: &InvariantReport| {
            let texts = report.breaches.iter().map(|b| (b.invariant.clone(), b.severity, b.message.clone()));
            texts.collect::<Vec<_>>()
        };

        let alone = findings(&verify(&mut ctx).await);
        assert_eq!(3, alone.len(), "{alone:?}");
        assert_eq!(("found before the failure", Severity::Integrity), (alone[0].2.as_str(), alone[0].1));
        assert!(alone[1].2.starts_with("check failed: ") && alone[1].2.contains("no_such_table"), "{alone:?}");
        assert_eq!(Severity::Unchecked, alone[1].1);
        assert_eq!("planted", alone[2].2);

        // The same inside a transaction of the caller, which goes on afterwards.
        let mut tx = ctx.db.begin().await;
        let inside = findings(&ctx.accounting.verify(&mut tx, None).await.unwrap());
        assert_eq!(alone, inside);
        assert_eq!(1, tx.int("select count(*) from accounting_ledgers").await);
        tx.commit().await.unwrap();
    }

    async fn the_worst_finding_decides_the_exit_code(mut ctx: Ctx) {
        charge_back_a_spent_deposit(&mut ctx).await;
        assert_eq!(Some(Severity::Attention), verify(&mut ctx).await.worst());

        ctx.accounting = ctx.accounting.clone().with_invariant(NoSuchCheck);
        let report = verify(&mut ctx).await;
        assert_eq!(Some(Severity::Unchecked), report.worst());
        assert_eq!(3, report.exit_code());

        ctx.accounting = ctx.accounting.clone().with_invariant(AlwaysBreached);
        let report = verify(&mut ctx).await;
        assert_eq!(Some(Severity::Integrity), report.worst());
        assert_eq!("integrity", report.worst().unwrap().as_str());
        assert_eq!(1, report.exit_code());
    }

    async fn verifying_an_unknown_ledger_fails(mut ctx: Ctx) {
        let unknown = ctx.accounting.verify(&mut ctx.db, Some(&["01HZZZZZZZZZZZZZZZZZZZZZZZ"])).await.unwrap();
        assert_eq!(3, unknown.exit_code());
        let known = ctx.accounting.verify(&mut ctx.db, Some(&[&ctx.ledger.id])).await.unwrap();
        assert_eq!(0, known.exit_code());
    }

    async fn a_non_ascii_entry_series_is_gapless(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.accounting.config_mut().numbering_series = "فاکتور".into();
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        assert_eq!(Some("فاکتور-2026-000001"), entry.number.as_deref());

        assert_eq!(Vec::<Breach>::new(), verify(&mut ctx).await.breaches);
    }

    async fn an_entry_without_a_number_in_a_numbered_year_is_a_breach(mut ctx: Ctx) {
        // An unnumbered year, then a counter for it (a raw write).
        ctx.accounting.config_mut().numbering_enabled = false;
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.accounting.config_mut().numbering_enabled = true;
        let counter = [("ledger_id", ctx.ledger.id.as_str()), ("series", "-JE"), ("scope", "2026"), ("next_value", "1")];
        ctx.db.exec(insert_sql("accounting_sequences", &counter)).await;

        assert_eq!(vec!["1 entries of fiscal year 2026 have no JE number"], messages(&verify(&mut ctx).await));
    }

    async fn rows_stay_in_their_ledger_on_every_driver(mut ctx: Ctx) {
        let new = NewLedger::new("Other", "USD", day("2026-01-01"), "UTC");
        let other = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        let assets = [ChartAccount::new("1000", "Assets", AccountType::Asset).group()];
        ctx.accounting.seed_chart(&mut ctx.db, &other, &assets).await.unwrap();
        let march = (day("2026-03-01"), day("2026-03-31"));
        ctx.accounting.prepare_periods(&mut ctx.db, &other, march.0, march.1).await.unwrap();
        let their_period = ctx.accounting.period(&mut ctx.db, &other, "2026-03").await.unwrap().unwrap();
        let their_parent = ctx.accounting.account(&mut ctx.db, &other, "1000").await.unwrap().id;
        let cash = account_id(&mut ctx, "1100").await;

        let entry = entry_sql(&ctx, &raw_id(1), &their_period.id, 1, &[]);
        let account = [
            ("id", raw_id(2)),
            ("ledger_id", ctx.ledger.id.clone()),
            ("code", "1999".into()),
            ("name", "x".into()),
            ("type", "asset".into()),
            ("parent_id", their_parent),
        ];
        let account: Vec<(&str, &str)> = account.iter().map(|(column, value)| (*column, value.as_str())).collect();
        let lock = [("account_id", cash.as_str()), ("currency", "QQQ"), ("party_key", ""), ("version", "0")];
        for (what, write) in [
            ("entry in another ledger's period", entry),
            ("parent in another ledger", insert_sql("accounting_accounts", &account)),
            ("balance lock in an undefined currency", insert_sql("accounting_balance_locks", &lock)),
        ] {
            let mut tx = ctx.db.begin().await;
            let stored = match tx.try_exec(write).await {
                // PostgreSQL checks the entry guard and deferred keys at commit.
                Ok(_) => tx.commit().await,
                Err(e) => Err(e),
            };
            assert_refused_by_the_schema(stored, what);
        }

        // A reversal of a reversal.
        let mut tx = ctx.db.begin().await;
        let sale = sale("S1", 10_000, "2026-03-10");
        let original = ctx.accounting.post(&mut tx, &ctx.ledger, &sale).await.unwrap();
        let reversal = ctx.accounting.reverse(&mut tx, &ctx.ledger, &original, "typo", None, None).await.unwrap();
        let row = [
            ("source_id", "2"),
            ("ledger_id", ctx.ledger.id.as_str()),
            ("reverses_entry_id", &reversal.id),
            ("is_reversal", "true"),
            ("reversed_is_reversal", "false"),
        ];
        let columns = [("id", raw_id(3)), ("period_id", reversal.period_id.clone()), ("fingerprint", "0".repeat(64))];
        let mut entry: Vec<(&str, &str)> = columns.iter().map(|(column, value)| (*column, value.as_str())).collect();
        entry.extend(row);
        entry.extend([
            ("entry_date", "2026-03-10"),
            ("description", "x"),
            ("source_type", "raw"),
            ("purpose", "raw"),
            ("transfer_count", "1"),
            ("created_at", "2026-03-15 10:00:00"),
        ]);
        let stored = match tx.try_exec(insert_sql("accounting_entries", &entry)).await {
            Ok(_) => tx.commit().await,
            Err(e) => Err(e),
        };
        assert_refused_by_the_schema(stored, "reversal of a reversal");
    }

    async fn a_stored_fiscal_year_the_calendar_disagrees_with_is_a_breach(mut ctx: Ctx) {
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap(); // 2026-03, fiscal year 2026
        // A raw row with the right bounds and a wrong year (the ledger's calendar starts in January).
        ctx.db.exec(period_sql(&ctx.ledger, &raw_id(1), "2026-05", "2025", "2026-05-01", "2026-06-01")).await;

        let report = verify(&mut ctx).await;
        let found = report.breaches.iter().filter(|b| b.invariant == "entries_within_their_period");
        let found: Vec<&str> = found.map(|b| b.message.as_str()).collect();
        assert_eq!(vec!["period 2026-05 is stored in fiscal year 2025; the calendar says 2026"], found);
    }

    async fn verify_fails_when_there_was_nothing_to_check(mut ctx: Ctx) {
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();

        // A connection pointed at an empty database must not pass silently.
        let report = verify(&mut ctx).await;
        assert!(report.breaches[0].message.contains("nothing was checked"));
        assert_eq!(3, report.exit_code());
    }

    async fn the_built_in_checks_run_whatever_the_config_lists(mut ctx: Ctx) {
        // Checks of the application's own come on top; nothing switches the built-in ones off.
        charge_back_a_spent_deposit(&mut ctx).await;

        let report = verify(&mut ctx).await;
        assert_eq!(vec!["never_negative_balances"], names(&report));
        // Allowed (a chargeback after the user spent it), but someone must settle it.
        assert_eq!(4, report.exit_code());
    }

    async fn a_period_hard_closed_before_it_ended_is_reported(mut ctx: Ctx) {
        ctx.accounting.config_mut().allow_early_close = true;
        for key in ["2026-01", "2026-02", "2026-03", "2026-04"] {
            ctx.hard_close(key).await.unwrap(); // today is 2026-03-15
        }
        async fn found(ctx: &mut Ctx) -> Vec<(String, Severity)> {
            let report = verify(ctx).await;
            let early = report.breaches.iter().filter(|b| b.invariant == "closed_periods_unchanged");
            early.map(|b| (b.context["period"].as_str().unwrap().into(), b.severity)).collect()
        }

        // Allowed early, but not before the period began: postings up to its end are refused.
        assert_eq!(vec![("2026-04".into(), Severity::Attention)], found(&mut ctx).await);
        // A close the crate would have refused (e.g. a raw write).
        ctx.accounting.config_mut().allow_early_close = false;
        let both = vec![("2026-03".to_owned(), Severity::Integrity), ("2026-04".into(), Severity::Integrity)];
        assert_eq!(both, found(&mut ctx).await);

        // One day of grace, for a host whose clock is behind the one that closed the period.
        ctx.freeze_at("2026-04-29 23:59:59");
        assert_eq!(both[1..], found(&mut ctx).await);
        ctx.freeze_at("2026-04-30 00:00:00");
        assert_eq!(both[..0], found(&mut ctx).await);
    }

    async fn a_balance_close_to_the_64_bit_limit_is_reported_before_it_is_unreadable(mut ctx: Ctx) {
        let deposit = |id: &str| {
            let line = |code: &str| Line::new(code, 3_000_000_000_000_000_000).currency("USDT").base_amount(100);
            draft("test", id, "p", "2026-03-10", "Deposit").increase(line("1100"))?.increase(line("3000"))
        };
        ctx.post(&deposit("1").unwrap()).await.unwrap();
        assert!(verify(&mut ctx).await.ok());

        ctx.post(&deposit("2").unwrap()).await.unwrap();
        let report = verify(&mut ctx).await;
        assert_eq!(Some(Severity::Attention), report.worst());
        assert_eq!(vec!["balances_fit", "balances_fit"], names(&report));
        assert_eq!("6000000000000000000", report.breaches[0].context["amount"]);
        let cash = ctx.accounting.account(&mut ctx.db, &ctx.ledger, "1100").await.unwrap();
        let balance = ctx.accounting.balance(&mut ctx.db, &cash, None, None, Some("USDT")).await.unwrap();
        assert_eq!(6_000_000_000_000_000_000, balance.amount);
        assert_refused!(ctx.accounting.balance(&mut ctx.db, &cash, None, None, Some("USDX")).await, InvalidEntry);
    }
}

sqlite_tests! {
    /// PostgreSQL refuses these rows itself.
    async fn raw_rows_a_constraint_would_refuse_are_reported_on_sqlite(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let mut rows = Vec::new();
        for (seq, changed) in [
            (2, &[("debit_party_type", "customer")][..]),               // type without id
            (3, &[("currency", "EUR"), ("base_currency", "EUR")][..]),  // not the ledger's base
            (4, &[("entry_id", "NO-SUCH-ENTRY")][..]),                  // orphan entry
            (5, &[("debit_account_id", "NO-SUCH-ACCOUNT")][..]),        // orphan account
        ] {
            rows.push(transfer_sql(&mut ctx, &entry.id, seq, changed).await);
        }
        rows.push(entry_sql(&ctx, &raw_id(1), &entry.period_id, 0, &[]));

        ctx.db.exec("pragma foreign_keys = off").await;
        for row in rows {
            ctx.db.exec(row).await;
        }
        ctx.db.exec("pragma foreign_keys = on").await;

        let findings = findings(&verify(&mut ctx).await);
        let malformed = findings.iter().filter(|f| {
            f.strip_prefix("entries_well_formed: transfer ")
                .and_then(|rest| rest.strip_suffix(" is malformed"))
                .is_some_and(|id| id.parse::<i64>().is_ok())
        });
        assert_eq!(2, malformed.count(), "{findings:?}");
        let empty = format!("entries_well_formed: entry {} has 0 of its 0 transfers", raw_id(1));
        assert_eq!(1, count(&findings, &empty), "{findings:?}");
        assert_eq!(2, count(&findings, "transfers_match_their_accounts: debit side"), "{findings:?}");
    }

    /// Raw entries need the triggers bypassed.
    async fn a_reversal_that_is_not_an_exact_mirror_is_reported(mut ctx: Ctx) {
        let original = ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        let id = raw_id(1);
        let reversal = [
            ("description", "forged"),
            ("reverses_entry_id", original.id.as_str()),
            ("is_reversal", "true"),
            ("reversed_is_reversal", "false"),
        ];
        let forged = entry_sql(&ctx, &id, &original.period_id, 3, &reversal);
        ctx.db.exec(forged).await;
        for (seq, debit, credit) in [
            (1, "4000", "1100"), // the true mirror
            (2, "5000", "2300"), // plus two rows on other accounts
            (3, "2300", "5000"), // that net to zero
        ] {
            let (debit, credit) = (account_id(&mut ctx, debit).await, account_id(&mut ctx, credit).await);
            let changed = [
                ("debit_account_id", debit.as_str()),
                ("credit_account_id", &credit),
                ("amount", "100"),
                ("base_amount", "100"),
            ];
            let row = transfer_sql(&mut ctx, &id, seq, &changed).await;
            ctx.db.exec(row).await;
        }

        assert!(names(&verify(&mut ctx).await).contains(&"reversals_mirror_originals"));
    }

    /// PostgreSQL refuses the raw start change; its breaches are planted in tests/postgres_guards.rs.
    async fn an_entry_before_the_books_start_and_a_reversed_year_end_close_are_reported(mut ctx: Ctx) {
        ctx.start_books_on("2025-01-01").await;
        let sale = ctx.post(&sale("S1", 1_000, "2025-06-10")).await.unwrap();
        let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "2025", "3900", None).await;
        let close = close.unwrap().unwrap();
        // Raw writes the crate refuses: a mirror of the close, and a start moved past an entry.
        let id = raw_id(1);
        let reversal = [
            ("entry_date", "2025-12-31"),
            ("is_adjustment", "true"),
            ("reverses_entry_id", close.id.as_str()),
            ("is_reversal", "true"),
            ("reversed_is_reversal", "false"),
        ];
        let forged = entry_sql(&ctx, &id, &close.period_id, close.transfer_count, &reversal);
        ctx.db.exec(forged).await;
        for t in ctx.transfers(&close).await {
            let (amount, base_amount) = (t.amount.to_string(), t.base_amount.to_string());
            let mirrored = [
                ("entry_date", "2025-12-31"),
                ("debit_account_id", t.credit_account_id.as_str()),
                ("credit_account_id", &t.debit_account_id),
                ("amount", &amount),
                ("base_amount", &base_amount),
                ("kind", t.kind.as_str()),
            ];
            let row = transfer_sql(&mut ctx, &id, t.seq, &mirrored).await;
            ctx.db.exec(row).await;
        }
        ctx.db.exec("update accounting_ledgers set starts_on = '2025-07-01'").await;

        assert_eq!(
            [
                format!(
                    "entries_within_their_period: entry {} is dated before the books start (2025-07-01)",
                    sale.id
                ),
                format!(
                    "reversals_mirror_originals: entry {id} reverses a year-end close or a hold entry, which are never \
                     reversed"
                ),
            ],
            *findings(&verify(&mut ctx).await)
        );
    }

    /// The reversal foreign key carries the ledger; SQLite lets the test switch it off.
    async fn a_mirrored_reversal_of_another_ledgers_entry_is_reported(mut ctx: Ctx) {
        let new = NewLedger::new("Other", "USD", day("2026-01-01"), "UTC");
        let other = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        let chart = [
            ChartAccount::new("1100", "Cash", AccountType::Asset),
            ChartAccount::new("4000", "Sales", AccountType::Revenue),
        ];
        ctx.accounting.seed_chart(&mut ctx.db, &other, &chart).await.unwrap();
        let theirs = ctx.accounting.post(&mut ctx.db, &other, &sale("S1", 100, "2026-03-10")).await.unwrap();
        let march = (day("2026-03-01"), day("2026-03-31"));
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, march.0, march.1).await.unwrap();
        let period = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2026-03").await.unwrap().unwrap();

        // A row that mirrors theirs, by account id, in this ledger: the mirror check alone would pass it.
        let id = raw_id(1);
        let sales = ctx.accounting.account(&mut ctx.db, &other, "4000").await.unwrap().id;
        let cash = ctx.accounting.account(&mut ctx.db, &other, "1100").await.unwrap().id;
        let reversal = [
            ("description", "forged"),
            ("reverses_entry_id", theirs.id.as_str()),
            ("is_reversal", "true"),
            ("reversed_is_reversal", "false"),
        ];
        let entry = entry_sql(&ctx, &id, &period.id, 1, &reversal);
        let changed = [
            ("debit_account_id", sales.as_str()),
            ("credit_account_id", &cash),
            ("amount", "100"),
            ("base_amount", "100"),
        ];
        let transfer = transfer_sql(&mut ctx, &id, 1, &changed).await;
        ctx.db.exec("pragma foreign_keys = off").await;
        ctx.db.exec(entry).await;
        ctx.db.exec(transfer).await;
        ctx.db.exec("pragma foreign_keys = on").await;

        let report = ctx.accounting.verify(&mut ctx.db, Some(&[&ctx.ledger.id])).await.unwrap();
        let wanted = format!("reversals_mirror_originals: entry {id} reverses an entry outside this ledger");
        assert!(findings(&report).contains(&wanted), "{report:?}");
    }

    /// PostgreSQL refuses these writes itself.
    async fn entry_numbers_are_checked_as_the_range_1_to_n(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        for id in ["S1", "S2", "S3"] {
            ctx.post(&sale(id, 10_000, "2026-03-10")).await.unwrap();
        }
        // A gap (000003 renumbered 000005) with the count unchanged.
        ctx.db.exec("update accounting_entries set number = 'JE-2026-000005' where number = 'JE-2026-000003'").await;
        assert!(names(&verify(&mut ctx).await).contains(&"numbers_are_gapless"));

        ctx.db.exec("update accounting_entries set number = 'JE-2026-000003' where number = 'JE-2026-000005'").await;
        assert_eq!(Vec::<Breach>::new(), verify(&mut ctx).await.breaches);

        // A deleted counter hides nothing.
        ctx.db.exec("delete from accounting_sequences").await;
        let report = verify(&mut ctx).await;
        assert!(messages(&report).contains(&"3 entries are numbered in a scope with no counter"), "{report:?}");
    }

    /// PostgreSQL refuses these writes itself.
    async fn a_non_digit_number_suffix_cannot_hide_a_gap(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        for i in 1..=12 {
            ctx.post(&sale(&format!("S{i}"), 100, "2026-03-10")).await.unwrap();
        }
        // Same length, sorts between 000004 and 000010: count, lowest and highest stay right.
        ctx.db.exec("update accounting_entries set number = 'JE-2026-00000:' where number = 'JE-2026-000005'").await;

        let report = verify(&mut ctx).await;
        let wanted = "JE-2026-* has 1 entries numbered in a non-canonical form";
        assert!(messages(&report).contains(&wanted), "{report:?}");
    }

    /// PostgreSQL refuses these writes itself.
    async fn row_rules_sqlite_has_no_check_for_are_reported(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        ctx.db.exec(format!("update accounting_entries set is_reversal = true where id = '{}'", entry.id)).await;
        ctx.db.exec("update accounting_accounts set revaluable = true where code = '4000'").await;
        ctx.db.exec("update accounting_accounts set parties = 'Required' where code = '2300'").await;

        let mut findings = findings(&verify(&mut ctx).await);
        findings.sort();
        let flags = "has reversal flags that disagree with reverses_entry_id";
        let rules = "has an invalid type, parties rule or revaluable flag";
        assert_eq!(
            vec![
                format!("reversals_mirror_originals: entry {} {flags}", entry.id),
                format!("transfers_match_their_accounts: account 2300 {rules}"),
                format!("transfers_match_their_accounts: account 4000 {rules}"),
            ],
            findings
        );
    }

    /// PostgreSQL refuses these writes itself.
    async fn numbers_in_a_non_canonical_form_cannot_hide_a_gap(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = true;
        for id in ["S1", "S2", "S3"] {
            ctx.post(&sale(id, 10_000, "2026-03-10")).await.unwrap();
        }
        // 1, 3, 3 written as 000001, 000003, 0000003: count, lowest and highest still match.
        ctx.db.exec("update accounting_entries set number = 'JE-2026-0000003' where number = 'JE-2026-000003'").await;
        ctx.db.exec("update accounting_entries set number = 'JE-2026-000003' where number = 'JE-2026-000002'").await;

        let report = verify(&mut ctx).await;
        let wanted = "JE-2026-* has 1 entries numbered in a non-canonical form";
        assert!(messages(&report).contains(&wanted), "{report:?}");
    }

    /// PostgreSQL refuses these rows itself.
    async fn a_capped_breach_list_says_it_was_capped(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();
        let row = transfer_sql(&mut ctx, &entry.id, 2, &[("kind", "bogus")]).await;
        let mut rows = String::new();
        for seq in 2..=1002 {
            rows.push_str(&row.replace("'2',", &format!("'{seq}',")));
            rows.push(';');
        }
        ctx.db.exec(rows).await;
        assert_eq!(1002, ctx.count("accounting_transfers").await);

        let report = verify(&mut ctx).await;
        let malformed: Vec<&str> = messages(&report).into_iter().filter(|m| m.contains("malformed")).collect();
        assert_eq!(1_001, malformed.len());
        assert!(malformed.contains(&"more than 1000 malformed transfers; only the first 1000 are listed"));
    }

    /// PostgreSQL refuses to reopen a hard-closed period.
    async fn a_hard_closed_period_set_back_to_open_is_reported(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.accounting.hard_close_period(&mut ctx.db, &ctx.ledger, "2026-01", None).await.unwrap();

        ctx.db.exec("update accounting_periods set status = 'open' where key = '2026-01'").await;
        ctx.post(&sale("S2", 500, "2026-01-15")).await.unwrap();

        let report = verify(&mut ctx).await;
        let reopened = "period 2026-01 is open but carries a hard-close record or certificate; a hard close is final";
        assert!(messages(&report).contains(&reopened), "{report:?}");
        assert!(messages(&report).contains(&"closed period 2026-01 changed since its close"), "{report:?}");
        assert_eq!(1, report.exit_code());
    }
}
