//! Balances, statements and reports, and the breaches `verify()` finds when they are planted.
//!
//! The parts of PeriodCloseTest, BoundariesTest, RobustnessTest, MultiCurrencyTest and PostingTest that are about
//! reads.

mod common;
#[allow(dead_code)]
#[path = "../examples/verify.rs"]
mod verify_example;

use common::{Ctx, assert_refused, day, db_tests, draft, expense, postgres_tests, sale, sqlite_tests};
use futures_util::TryStreamExt as _;
use general_ledger::{
    Account, AccountType, Balance, Breach, ChartAccount, CheckFuture, Conn, EntryDraft, Invariant, InvariantReport,
    Ledger, Line, PartyRule, Reference, Result, Severity, StatementLine, StatementOptions,
};

async fn account(ctx: &mut Ctx, code: &str) -> Account {
    ctx.accounting.account(&mut ctx.db, &ctx.ledger, code).await.unwrap()
}

/// An account's value in the base currency, at the end of `as_of` or of all time.
async fn bal(ctx: &mut Ctx, code: &str, as_of: Option<&str>) -> i64 {
    let account = account(ctx, code).await;
    ctx.accounting.base_balance(&mut ctx.db, &account, as_of.map(day), None).await.unwrap()
}

async fn hard_close(ctx: &mut Ctx, key: &str) {
    ctx.accounting.hard_close_period(&mut ctx.db, &ctx.ledger, key, None).await.unwrap();
}

async fn statement(
    ctx: &mut Ctx,
    code: &str,
    from: &str,
    to: &str,
    options: StatementOptions,
) -> Result<Vec<StatementLine>> {
    let account = account(ctx, code).await;
    let statement = ctx.accounting.statement(&mut ctx.db, &account, day(from), day(to), options).await?;
    statement.lines(&mut ctx.db).try_collect().await
}

fn detailed() -> StatementOptions {
    StatementOptions { detailed: true, ..StatementOptions::default() }
}

/// Debit, credit and running balance of each line.
fn figures(lines: &[StatementLine]) -> Vec<(i64, i64, i64)> {
    lines.iter().map(|l| (l.debit, l.credit, l.balance)).collect()
}

async fn verify(ctx: &mut Ctx) -> InvariantReport {
    ctx.accounting.verify(&mut ctx.db, None).await.unwrap()
}

/// What `verify()` finds after `tamper`, which is rolled back.
async fn verify_with(ctx: &mut Ctx, tamper: &[&str]) -> InvariantReport {
    let mut tx = ctx.db.begin().await;
    for sql in tamper {
        tx.exec(*sql).await;
    }
    let report = ctx.accounting.verify(&mut tx, None).await.unwrap();
    tx.rollback().await;
    report
}

fn messages(report: &InvariantReport) -> Vec<&str> {
    report.breaches.iter().map(|b| b.message.as_str()).collect()
}

fn finds(report: &InvariantReport, invariant: &str) -> bool {
    report.breaches.iter().any(|b| b.invariant == invariant)
}

fn mentions(report: &InvariantReport, text: &str) -> bool {
    report.breaches.iter().any(|b| b.message.contains(text))
}

fn invoice(id: &str, party: &Reference, amount: i64, date: &str) -> EntryDraft {
    draft("inv", id, "issue", date, &format!("Invoice {id}"))
        .increase(Line::new("1200", amount).party(party))
        .and_then(|d| d.increase(("4000", amount)))
        .unwrap()
}

/// The chart of MultiCurrencyTest.
async fn seed_wallets(ctx: &mut Ctx) {
    ctx.seed(&[
        ChartAccount::new("1150", "USDT hot wallet", AccountType::Asset).fixed_currency("USDT").revaluable(),
        ChartAccount::new("2150", "User USDT balances", AccountType::Liability)
            .fixed_currency("USDT")
            .parties(PartyRule::Required)
            .revaluable(),
        ChartAccount::new("7900", "Exchange gains and losses", AccountType::Revenue),
    ])
    .await;
    ctx.use_exchange_account(Some("7900")).await;
}

fn usdt(code: &str, amount: i64, cents: i64) -> Line {
    Line::new(code, amount).currency("USDT").base_amount(cents)
}

fn deposit(party: &Reference, id: &str, amount: i64, cents: i64) -> EntryDraft {
    draft("dep", id, "deposit", "2026-03-10", "Deposit")
        .increase(usdt("1150", amount, cents))
        .and_then(|d| d.increase(usdt("2150", amount, cents).party(party)))
        .unwrap()
}

fn shape(balances: &[Balance]) -> Vec<(&str, i64, i64)> {
    balances.iter().map(|b| (b.currency.as_str(), b.amount, b.base_amount)).collect()
}

/// Finds something, then breaks.
struct FailsMidway;

impl Invariant for FailsMidway {
    fn name(&self) -> &str {
        "fails_midway"
    }

    fn check<'a>(&'a self, _: Conn<'a>, ledger: &'a Ledger, found: &'a mut Vec<Breach>) -> CheckFuture<'a> {
        Box::pin(async move {
            found.push(Breach::new(self.name(), &ledger.id, "found first"));
            Err("then broke".into())
        })
    }
}

// PeriodCloseTest
db_tests! {
    async fn balances_roll_forward_from_closed_periods_exactly(mut ctx: Ctx) {
        let customer = ctx.customer.clone();
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&invoice("1", &customer, 400, "2026-01-12")).await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-02-10")).await.unwrap();
        ctx.post(&expense("rent", 500, "2026-02-20")).await.unwrap();
        ctx.post(&sale("S3", 4_000, "2026-03-05")).await.unwrap();

        async fn read(ctx: &mut Ctx) -> Vec<i64> {
            let mut found = Vec::new();
            for as_of in [None, Some("2026-01-31"), Some("2026-02-15"), Some("2026-02-28")] {
                found.push(bal(ctx, "1100", as_of).await);
            }
            let (receivables, customer) = (account(ctx, "1200").await, ctx.customer.clone());
            let of = ctx.accounting.base_balance(&mut ctx.db, &receivables, None, Some(&customer));
            found.push(of.await.unwrap());
            found
        }
        let before = read(&mut ctx).await;
        let trial_before = ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap();

        hard_close(&mut ctx, "2026-01").await;
        hard_close(&mut ctx, "2026-02").await;

        assert_eq!(vec![6_500, 1_000, 3_000, 2_500, 400], before);
        assert_eq!(before, read(&mut ctx).await);
        assert_eq!(trial_before, ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap());
    }

    async fn roll_forward_is_skipped_over_an_out_of_order_close(mut ctx: Ctx) {
        ctx.accounting.config_mut().sequential_close = false;
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-02-10")).await.unwrap();
        hard_close(&mut ctx, "2026-02").await;
        ctx.accounting.config_mut().sequential_close = true;

        assert_eq!(3_000, bal(&mut ctx, "1100", None).await);
        assert_eq!(3_000, bal(&mut ctx, "1100", Some("2026-02-28")).await);
    }

    async fn a_statement_shows_one_line_per_entry_with_the_other_side(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-02-10")).await.unwrap();
        let pos = draft("pos", "day", "close", "2026-03-02", "POS day")
            .increase(("1100", 2_200))
            .and_then(|d| d.increase(("4000", 2_000)))
            .and_then(|d| d.increase(("2300", 200)))
            .unwrap();
        ctx.post(&pos).await.unwrap();
        ctx.post(&expense("rent", 500, "2026-03-03")).await.unwrap();

        let lines = statement(&mut ctx, "1100", "2026-03-01", "2026-03-31", Default::default()).await.unwrap();
        assert_eq!(vec![(2_200, 0, 3_200), (0, 500, 2_700)], figures(&lines));
        assert_eq!(vec!["2300", "4000"], lines[0].counter_accounts);
        assert_eq!(vec!["5000"], lines[1].counter_accounts);

        // One line per line as written: the 2,200 is one line, however the pairing stored it.
        let lines = statement(&mut ctx, "1100", "2026-03-01", "2026-03-31", detailed()).await.unwrap();
        assert_eq!(vec![(2_200, 0, 3_200), (0, 500, 2_700)], figures(&lines));
    }

    async fn a_long_statement_pages_by_key_and_can_be_read_twice(mut ctx: Ctx) {
        ctx.accounting.config_mut().numbering_enabled = false;
        for i in 1..=520 {
            ctx.post(&sale(&format!("S{i}"), 1, &format!("2026-03-{:02}", 1 + i % 14))).await.unwrap();
        }

        let cash = account(&mut ctx, "1100").await;
        for options in [StatementOptions::default(), detailed()] {
            let (from, to) = (day("2026-03-01"), day("2026-03-31"));
            let statement = ctx.accounting.statement(&mut ctx.db, &cash, from, to, options).await.unwrap();
            let first: Vec<StatementLine> = statement.lines(&mut ctx.db).try_collect().await.unwrap();
            let second: Vec<StatementLine> = statement.lines(&mut ctx.db).try_collect().await.unwrap();

            assert_eq!(520, first.len());
            assert_eq!(first, second);
            let mut entries: Vec<&str> = first.iter().map(|l| l.entry_id.as_str()).collect();
            entries.sort_unstable();
            entries.dedup();
            assert_eq!(520, entries.len());
            assert_eq!(520, first.last().unwrap().balance);
        }
    }

    async fn balances_inside_a_closed_period_and_after_an_out_of_order_close(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 200, "2026-01-20")).await.unwrap();
        hard_close(&mut ctx, "2026-01").await;

        assert_eq!(100, bal(&mut ctx, "1100", Some("2026-01-15")).await); // strictly inside the closed month
        assert_eq!(300, bal(&mut ctx, "1100", Some("2026-01-31")).await); // its last day

        // Without sequential close, a later month closes first: its certificate cannot be rolled forward over the open
        // month before it.
        ctx.accounting.config_mut().sequential_close = false;
        ctx.post(&sale("S3", 400, "2026-02-10")).await.unwrap();
        ctx.post(&expense("E1", 50, "2026-03-02")).await.unwrap();
        let (from, to) = (day("2026-02-01"), day("2026-03-01"));
        ctx.accounting.prepare_periods(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();
        ctx.freeze_at("2026-04-15 10:00:00");
        hard_close(&mut ctx, "2026-03").await;
        assert_eq!(650, bal(&mut ctx, "1100", None).await);
        assert_eq!(700, bal(&mut ctx, "1100", Some("2026-02-28")).await);
    }

    async fn a_statement_reads_its_opening_when_enumerated(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-03-02")).await.unwrap();
        let cash = account(&mut ctx, "1100").await;
        let (from, to) = (day("2026-03-01"), day("2026-03-31"));
        let statement = ctx.accounting.statement(&mut ctx.db, &cash, from, to, Default::default()).await.unwrap();
        // Backdated after the call, before the rows are read.
        ctx.post(&sale("S0", 500, "2026-02-20")).await.unwrap();

        let lines: Vec<StatementLine> = statement.lines(&mut ctx.db).try_collect().await.unwrap();
        assert_eq!(1_500, lines.last().unwrap().balance);
        assert_eq!(bal(&mut ctx, "1100", Some("2026-03-31")).await, lines.last().unwrap().balance);
    }

    async fn a_statement_from_the_first_possible_day(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-03-02")).await.unwrap();

        let lines = statement(&mut ctx, "1100", "0001-01-01", "2026-03-31", Default::default()).await.unwrap();
        assert_eq!(vec![(1_000, 0, 1_000)], figures(&lines));
    }

    async fn a_statement_balance_past_64_bits_overflows_cleanly(mut ctx: Ctx) {
        ctx.accounting.config_mut().max_line_amount = None;
        ctx.post(&sale("S1", 5_000_000_000_000_000_000, "2026-03-02")).await.unwrap();
        ctx.post(&sale("S2", 5_000_000_000_000_000_000, "2026-03-03")).await.unwrap();

        assert_refused!(statement(&mut ctx, "4000", "2026-03-01", "2026-03-31", Default::default()).await, Overflow);
    }

    async fn a_statement_credit_of_exactly_2_pow_63_overflows_cleanly(mut ctx: Ctx) {
        ctx.accounting.config_mut().max_line_amount = None;
        // Two credits of 2^62 on cash in one entry: the entry's net is -2^63.
        let half = 1 << 62;
        let entry = draft("t", "1", "p", "2026-03-10", "x")
            .decrease(("1100", half))
            .and_then(|d| d.decrease(("1100", half)))
            .and_then(|d| d.increase(("5000", half)))
            .and_then(|d| d.increase(("5000", half)))
            .unwrap();
        ctx.post(&entry).await.unwrap();

        assert_refused!(statement(&mut ctx, "1100", "2026-03-01", "2026-03-31", Default::default()).await, Overflow);
    }

    async fn a_party_statement_rolls_forward_that_party_only(mut ctx: Ctx) {
        let (customer, other) = (ctx.customer.clone(), Reference::new("customer", 2));
        ctx.post(&invoice("1", &customer, 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&invoice("2", &other, 7_000, "2026-01-11")).await.unwrap();
        hard_close(&mut ctx, "2026-01").await;
        ctx.post(&invoice("3", &customer, 300, "2026-03-02")).await.unwrap();
        ctx.post(&invoice("4", &other, 9_000, "2026-03-03")).await.unwrap();

        let options = StatementOptions { party: Some(customer), ..Default::default() };
        let lines = statement(&mut ctx, "1200", "2026-02-01", "2026-03-31", options).await.unwrap();
        assert_eq!(vec![(300, 0, 1_300)], figures(&lines));
        let options = StatementOptions { party: Some(other), currency: Some("USD".into()), ..Default::default() };
        let lines = statement(&mut ctx, "1200", "2026-02-01", "2026-03-31", options).await.unwrap();
        assert_eq!(vec![(9_000, 0, 16_000)], figures(&lines));
    }

    /// The nearest thing to an unsaved model is a reference with an empty id.
    async fn reads_refuse_an_unsaved_party_and_an_unknown_currency(mut ctx: Ctx) {
        let customer = ctx.customer.clone();
        ctx.post(&invoice("1", &customer, 1_000, "2026-03-02")).await.unwrap();
        let receivables = account(&mut ctx, "1200").await;
        let unsaved = Reference::new("customer", "");

        let party = Some(&unsaved);
        assert_refused!(ctx.accounting.balance(&mut ctx.db, &receivables, None, party, None).await, InvalidArgument);
        assert_refused!(ctx.accounting.base_balance(&mut ctx.db, &receivables, None, party).await, InvalidArgument);
        let options = StatementOptions { party: Some(unsaved), ..Default::default() };
        assert_refused!(statement(&mut ctx, "1200", "2026-03-01", "2026-03-31", options).await, InvalidArgument);

        let options = StatementOptions { currency: Some("XYZ".into()), ..Default::default() };
        assert_refused!(statement(&mut ctx, "1200", "2026-03-01", "2026-03-31", options).await, InvalidEntry);
    }

    async fn a_swapped_date_range_is_refused_not_read_as_empty(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-03-10")).await.unwrap();
        let (first, last) = (day("2026-01-01"), day("2026-12-31"));
        let swapped = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, last, first).await;
        assert_refused!(swapped, InvalidArgument, "starts after it ends");
        let swapped = statement(&mut ctx, "1100", "2026-03-31", "2026-03-01", Default::default()).await;
        assert_refused!(swapped, InvalidArgument, "starts after it ends");

        let income = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, first, last).await.unwrap();
        assert_eq!(1_000, income.net_income().unwrap());
    }

    async fn a_detailed_statement_reads_counter_accounts_from_the_whole_entry(mut ctx: Ctx) {
        // Cash and fees up; receivable and revenue down: the pairing splits cash between two credits.
        let customer = ctx.customer.clone();
        let mixed = draft("t", "1", "p", "2026-03-02", "Mixed")
            .increase(("1100", 50))
            .and_then(|d| d.increase(("5000", 10)))
            .and_then(|d| d.decrease(Line::new("1200", 30).party(&customer)))
            .and_then(|d| d.increase(("4000", 30)))
            .unwrap();
        ctx.post(&mixed).await.unwrap();

        let lines = statement(&mut ctx, "1100", "2026-03-01", "2026-03-31", detailed()).await.unwrap();

        // Stored over two transfers, shown as the one line written.
        let cash = account(&mut ctx, "1100").await.id;
        let stored = format!("select count(*) from accounting_transfers where debit_account_id = '{cash}'");
        assert_eq!(2, ctx.db.int(stored).await);
        assert_eq!(1, lines.len());
        assert_eq!(50, lines[0].debit);
        assert_eq!(vec!["1200", "4000"], lines[0].counter_accounts);
    }
}

postgres_tests! {
    /// The PHP test closes January from a query listener. Here a second connection does, while a lock holds the reader
    /// between the certificates it has summed and the open rows it reads next.
    async fn a_close_committed_while_a_balance_is_read_is_not_lost(mut ctx: Ctx) {
        ctx.accounting.config_mut().sequential_close = false;
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 2_000, "2026-02-10")).await.unwrap();
        hard_close(&mut ctx, "2026-02").await;
        let cash = account(&mut ctx, "1100").await;

        let mut other = ctx.db.connect().await;
        let mut closing = other.begin().await;
        closing.exec("lock table accounting_transfers in access exclusive mode").await;
        let close_january = async {
            let waiting = "select count(*) from pg_locks where not granted
                and relation = 'accounting_transfers'::regclass";
            while closing.int(waiting).await == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            ctx.accounting.hard_close_period(&mut closing, &ctx.ledger, "2026-01", None).await.unwrap();
            closing.commit().await.unwrap();
        };
        let read = ctx.accounting.base_balance(&mut ctx.db, &cash, None, None);
        let both = async { tokio::join!(read, close_january) };
        let (balance, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), both).await.unwrap();

        assert_eq!(3_000, balance.unwrap());
        assert_eq!(2, ctx.db.int("select count(*) from accounting_periods where status = 'closed'").await);
        assert_eq!(3_000, bal(&mut ctx, "1100", None).await);
    }
}

// BoundariesTest
db_tests! {
    async fn entries_on_the_first_day_after_a_hard_close_count_in_balances(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 500, "2026-02-01")).await.unwrap();
        hard_close(&mut ctx, "2026-01").await;
        assert_eq!(1_500, bal(&mut ctx, "1100", None).await);
        assert_eq!(1_500, bal(&mut ctx, "1100", Some("2026-02-01")).await);
    }

    async fn a_statement_includes_its_last_day(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-03-10")).await.unwrap();
        let lines = statement(&mut ctx, "1100", "2026-03-01", "2026-03-10", Default::default()).await.unwrap();
        assert_eq!(1, lines.len());
    }
}

// PostgreSQL refuses these writes itself; SQLite has only the invariants.
sqlite_tests! {
    async fn the_checker_finds_each_planted_breach(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        let eur = |code: &str| Line::new(code, 100).currency("EUR").base_amount(110);
        let fx = draft("fx", "1", "p", "2026-01-11", "FX").increase(eur("1100")).unwrap().increase(eur("4000")).unwrap();
        ctx.post(&fx).await.unwrap();
        assert!(verify(&mut ctx).await.ok());

        let one_party = "update accounting_transfers set debit_party_type = 't', debit_party_id = '1'
            where id = (select min(id) from accounting_transfers where currency = 'USD')";
        let cases: [(&str, &[&[&str]]); 3] = [
            ("entries_well_formed", &[
                &["update accounting_transfers set base_amount = -5 where currency = 'EUR'"],
                &["update accounting_transfers set amount = 0, base_amount = 0 where currency = 'USD'"],
                &["update accounting_transfers set base_amount = amount + 1 where currency = 'USD'"],
                &["update accounting_transfers set credit_party_type = 'x' where currency = 'USD'"],
            ]),
            ("entries_within_their_period", &[
                &["update accounting_periods set starts_on = '2026-01-11' where key = '2026-01'"],
                &["update accounting_periods set ends_before = '2026-01-10' where key = '2026-01'"],
            ]),
            ("transfers_match_their_accounts", &[
                &["update accounting_accounts set is_postable = false where code = '1100'"],
                &["update accounting_accounts set parties = 'required' where code = '1100'"],
                &["update accounting_accounts set parties = 'none' where code = '1100'", one_party],
                &["update accounting_accounts set fixed_currency = 'USD' where code = '1100'"],
            ]),
        ];
        for (name, plants) in cases {
            for plant in plants {
                let report = verify_with(&mut ctx, plant).await;
                assert!(finds(&report, name), "{name} planted by {plant:?} but not found: {report:?}");
                if name == "entries_within_their_period" {
                    assert!(mentions(&report, "dated outside its period"), "{plant:?}: {report:?}");
                }
            }
        }
    }

    async fn the_checker_finds_a_balance_one_unit_below_zero(mut ctx: Ctx) {
        ctx.seed(&[ChartAccount::new("2170", "Customer credit", AccountType::Liability)]).await;
        let up = draft("c", "1", "up", "2026-03-10", "Credit").increase(("1100", 100)).unwrap();
        ctx.post(&up.increase(("2170", 100)).unwrap()).await.unwrap();
        let down = draft("c", "2", "dn", "2026-03-10", "Refund").decrease(("2170", 101)).unwrap();
        ctx.post(&down.decrease(("1100", 101)).unwrap()).await.unwrap();
        assert!(!finds(&verify(&mut ctx).await, "never_negative_balances"));

        ctx.db.exec("update accounting_accounts set never_negative = true where code = '2170'").await;
        assert!(finds(&verify(&mut ctx).await, "never_negative_balances"));
    }

    async fn the_checker_finds_a_tampered_closed_period(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-10")).await.unwrap();
        hard_close(&mut ctx, "2026-01").await;
        assert_eq!(Vec::<Breach>::new(), verify(&mut ctx).await.breaches);

        let totals = "update accounting_period_balances set net_amount = 1001 where net_amount = 1000";
        assert!(mentions(&verify_with(&mut ctx, &[totals]).await, "stored totals of period 2026-01 disagree"));

        let entries = "update accounting_periods set entry_count = 99 where key = '2026-01'";
        assert!(mentions(&verify_with(&mut ctx, &[entries]).await, "changed since its close"));
    }

    async fn the_checker_finds_a_contra_balance_below_zero(mut ctx: Ctx) {
        ctx.seed(&[ChartAccount::new("1190", "Allowance", AccountType::Asset).contra()]).await;
        let up = draft("a", "1", "up", "2026-03-10", "Allowance").increase(("1190", 500)).unwrap();
        ctx.post(&up.increase(("5000", 500)).unwrap()).await.unwrap();
        let down = draft("a", "2", "dn", "2026-03-10", "Write-off").decrease(("1190", 600)).unwrap();
        ctx.post(&down.decrease(("5000", 600)).unwrap()).await.unwrap();
        assert!(!finds(&verify(&mut ctx).await, "never_negative_balances"));

        ctx.db.exec("update accounting_accounts set never_negative = true where code = '1190'").await;
        assert!(finds(&verify(&mut ctx).await, "never_negative_balances"));
    }

    async fn the_checker_finds_each_breach_at_its_edge(mut ctx: Ctx) {
        ctx.post(&sale("S1", 1_000, "2026-01-31")).await.unwrap();
        let sides = ctx.db.value("select sql from sqlite_master where name = 'accounting_transfer_sides'").await;
        let unbalanced = |column: &str| {
            let changed = sides.replace(&format!("-t.{column}"), &format!("-t.{column} + 1"));
            assert_ne!(sides, changed);
            changed
        };
        let (units, base) = (unbalanced("amount"), unbalanced("base_amount"));
        let drop_view = "drop view accounting_transfer_sides";
        let cases: [(&str, &[&str]); 5] = [
            ("dated outside its period", &["update accounting_periods set ends_before = '2026-01-31'"]),
            ("numbered outside 1..1", &["update accounting_transfers set seq = 0"]),
            (
                "more than half of what a 64-bit integer holds",
                &["update accounting_transfers set currency = 'EUR', base_amount = 5000000000000000000"],
            ),
            ("does not balance in USD", &[drop_view, &units]),
            ("does not balance in the base currency", &[drop_view, &base]),
        ];
        for (expected, tamper) in cases {
            let report = verify_with(&mut ctx, tamper).await;
            assert!(!report.ok());
            assert!(mentions(&report, expected), "{expected}: {report:?}");
        }
        assert!(verify(&mut ctx).await.ok());
    }
}

// RobustnessTest
db_tests! {
    async fn verify_is_not_ok_when_it_checked_nothing(mut ctx: Ctx) {
        let nothing = ctx.accounting.verify(&mut ctx.db, Some(&[])).await.unwrap();
        assert_eq!(Some(Severity::Unchecked), nothing.worst());
        ctx.accounting.purge_ledger(&mut ctx.db, &ctx.ledger).await.unwrap();
        let purged = ctx.accounting.verify(&mut ctx.db, Some(&[&ctx.ledger.id])).await.unwrap();
        assert_eq!(Some(Severity::Unchecked), purged.worst());
    }

    /// `verify()` takes ids, so there is no stale ledger to hand it; the settings it reads are still the current ones.
    async fn verify_reads_the_ledgers_current_settings(mut ctx: Ctx) {
        ctx.seed(&[
            ChartAccount::new("7900", "FX", AccountType::Revenue),
            ChartAccount::new("7950", "FX 2", AccountType::Revenue),
        ])
        .await;
        ctx.use_exchange_account(Some("7900")).await;
        let stale = ctx.ledger.clone();
        ctx.use_exchange_account(Some("7950")).await;
        let fee = draft("t", "1", "p", "2026-03-10", "Fee").increase(("1100", 5)).unwrap();
        ctx.post(&fee.increase(("7900", 5)).unwrap()).await.unwrap();

        let report = ctx.accounting.verify(&mut ctx.db, Some(&[&stale.id])).await.unwrap();
        assert_eq!(Vec::<Breach>::new(), report.breaches);
    }

    async fn a_document_counter_is_not_read_as_a_gap_once_its_series_numbers_the_journal(mut ctx: Ctx) {
        async fn next_number(ctx: &mut Ctx, scope: &str) {
            let mut tx = ctx.db.begin().await;
            ctx.accounting.next_number(&mut tx, &ctx.ledger, "INV", scope).await.unwrap();
            tx.commit().await.unwrap();
        }
        next_number(&mut ctx, "main").await;
        // A year already numbered in another series, with documents in INV.
        ctx.accounting.config_mut().numbering_enabled = true;
        ctx.start_books_on("2025-01-01").await;
        ctx.post(&sale("S0", 100, "2025-02-01")).await.unwrap();
        next_number(&mut ctx, "2025").await;
        ctx.accounting.config_mut().numbering_series = "INV".into();
        ctx.post(&sale("S1", 10_000, "2026-03-10")).await.unwrap();

        assert_eq!(Vec::<Breach>::new(), verify(&mut ctx).await.breaches);
    }

    /// A party is a type and an id here, so a deleted one is one no table knows.
    async fn a_deleted_partys_balance_can_still_be_read(mut ctx: Ctx) {
        let gone = Reference::new("customer", "deleted");
        ctx.post(&invoice("1", &gone, 100, "2026-03-10")).await.unwrap();

        let receivables = account(&mut ctx, "1200").await;
        let balance = ctx.accounting.balance(&mut ctx.db, &receivables, None, Some(&gone), None).await.unwrap();
        assert_eq!(100, balance.amount);
        let options = StatementOptions { party: Some(gone), ..Default::default() };
        assert_eq!(1, statement(&mut ctx, "1200", "2026-03-01", "2026-03-31", options).await.unwrap().len());
    }

    async fn a_failing_check_keeps_what_it_found(mut ctx: Ctx) {
        ctx.accounting = ctx.accounting.clone().with_invariant(FailsMidway);
        assert_eq!(vec!["found first", "check failed: then broke"], messages(&verify(&mut ctx).await));
    }

    /// Not in the PHP tests. On SQLite the PHP package returns the rows read before a sum overflows as if they were
    /// all: a trial balance of one account, and it does not say so. Every read here fails instead, on both databases.
    async fn a_sum_past_64_bits_is_an_error_not_a_partial_report(mut ctx: Ctx) {
        ctx.accounting.config_mut().max_line_amount = None;
        // Cash comes first and fits, so a partial answer would have a row to show.
        ctx.post(&expense("E1", 300, "2026-01-05")).await.unwrap();
        for (id, date) in [("1", "2026-01-10"), ("2", "2026-03-10")] {
            let huge = draft("huge", id, "p", date, "Huge").increase(("5000", 5_000_000_000_000_000_000)).unwrap();
            ctx.post(&huge.increase(("4000", 5_000_000_000_000_000_000)).unwrap()).await.unwrap();
        }

        // First in one sum, then as a closed period plus the open rows.
        for closed in [false, true] {
            if closed {
                hard_close(&mut ctx, "2026-01").await;
            }
            let sales = account(&mut ctx, "4000").await;
            let accounting = ctx.accounting.clone();
            assert_refused!(accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await, Overflow);
            assert_refused!(accounting.base_balance(&mut ctx.db, &sales, None, None).await, Overflow);
            assert_refused!(accounting.balance(&mut ctx.db, &sales, None, None, None).await, Overflow);
            assert_refused!(accounting.balances(&mut ctx.db, &sales, None, None).await, Overflow);
            let year = (day("2026-01-01"), day("2026-12-31"));
            assert_refused!(accounting.income_statement(&mut ctx.db, &ctx.ledger, year.0, year.1).await, Overflow);
            assert_refused!(statement(&mut ctx, "4000", "2026-01-01", "2026-12-31", detailed()).await, Overflow);

            // What fits is still answered.
            assert_eq!(-300, bal(&mut ctx, "1100", None).await);
            let january = accounting.trial_balance(&mut ctx.db, &ctx.ledger, Some(day("2026-01-31"))).await.unwrap();
            assert!(january.is_balanced().unwrap());
            assert_eq!(3, january.rows.len());

            // And the checker does not pass books it could not add up.
            let report = verify(&mut ctx).await;
            assert!(finds(&report, "balances_fit"), "{report:?}");
        }
    }
}

/// The example is the counterpart of the accounting:verify command.
#[tokio::test]
async fn a_verify_command_that_cannot_read_exits_unchecked() {
    for url in ["sqlite:/no/such/file.sqlite", "postgres://127.0.0.1:1/none"] {
        assert_eq!(3, verify_example::run(url, &[]).await, "{url}");
    }
}

// PostgreSQL refuses these writes itself.
sqlite_tests! {
    async fn verify_sees_what_only_postgresql_constrains(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        for (expected, tamper) in [
            ("unknown status", "update accounting_periods set status = 'bogus'"),
            ("numbered outside 1..1", "update accounting_transfers set seq = 9"),
            ("malformed", "update accounting_transfers set amount = 10.5, base_amount = 10.5"),
        ] {
            let report = verify_with(&mut ctx, &[tamper]).await;
            assert!(mentions(&report, expected), "{expected}: {report:?}");
        }
    }

    /// Not in the PHP tests: PHP still reads such an account.
    async fn an_account_with_an_unknown_party_rule_is_refused_but_stays_in_the_reports(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-03-10")).await.unwrap();
        ctx.db.exec("update accounting_accounts set parties = 'bogus' where code = '1100'").await;

        let cash = ctx.accounting.account(&mut ctx.db, &ctx.ledger, "1100").await.unwrap_err();
        assert!(cash.to_string().contains("bogus"), "{cash}");
        ctx.accounting.accounts(&mut ctx.db, &ctx.ledger).await.unwrap_err();

        let trial = ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap();
        let nets: Vec<(&str, i64)> = trial.rows.iter().map(|row| (row.code.as_str(), row.net)).collect();
        assert_eq!(vec![("1100", 100), ("4000", -100)], nets);
        assert!(mentions(&verify(&mut ctx).await, "account 1100 has an invalid type, parties rule or revaluable flag"));
    }

    async fn tampering_shows_next_to_a_period_of_unknown_status(mut ctx: Ctx) {
        for month in ["2026-01", "2026-02"] {
            ctx.post(&sale(month, 100, &format!("{month}-10"))).await.unwrap();
            hard_close(&mut ctx, month).await;
        }
        ctx.db.exec("update accounting_periods set entry_count = 9 where key = '2026-01'").await;
        ctx.db.exec("update accounting_periods set status = 'bogus' where key = '2026-02'").await;

        let report = verify(&mut ctx).await;
        let messages = messages(&report);
        assert!(messages.contains(&"closed period 2026-01 changed since its close"), "{messages:?}");
        assert!(messages.contains(&"period 2026-02 has the unknown status 'bogus'"), "{messages:?}");
        assert!(!mentions(&report, "check failed"), "{messages:?}");
    }
}

// MultiCurrencyTest
db_tests! {
    async fn balances_lists_every_currency_an_account_holds(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        ctx.seed(&[ChartAccount::new("1300", "Mixed wallet", AccountType::Asset)]).await;
        let buy = draft("x", "1", "buy", "2026-03-10", "Buy USDT").increase(usdt("1300", 2_000_000, 200)).unwrap();
        ctx.post(&buy.decrease(("1100", 200)).unwrap()).await.unwrap();
        let wallet = account(&mut ctx, "1300").await;

        // balance() reads one currency, the base currency by default here.
        let balance = ctx.accounting.balance(&mut ctx.db, &wallet, None, None, None).await.unwrap();
        assert_eq!(("USD", 0), (balance.currency.as_str(), balance.amount));
        let balances = ctx.accounting.balances(&mut ctx.db, &wallet, None, None).await.unwrap();
        assert_eq!(vec![("USDT", 2_000_000, 200)], shape(&balances));
        let users = account(&mut ctx, "2150").await;
        assert_eq!(Vec::<Balance>::new(), ctx.accounting.balances(&mut ctx.db, &users, None, None).await.unwrap());
    }

    async fn balances_reads_every_currency_of_one_party_as_of_a_date(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let (customer, other) = (ctx.customer.clone(), Reference::new("customer", 2));
        let owe = |id: &str, party: &Reference, amount: i64, currency: &str, base: i64, date: &str| {
            let line = |code: &str| Line::new(code, amount).currency(currency).base_amount(base);
            draft("x", id, "owe", date, "Owe").increase(line("1200").party(party))?.decrease(line("1100"))
        };
        for entry in [
            owe("1", &customer, 100, "USD", 100, "2026-01-10"),
            owe("2", &customer, 5_000_000, "USDT", 50, "2026-01-20"),
            owe("3", &other, 7_000_000, "USDT", 70, "2026-01-20"),
        ] {
            ctx.post(&entry.unwrap()).await.unwrap();
        }
        hard_close(&mut ctx, "2026-01").await;
        ctx.post(&owe("4", &customer, 2_000_000, "USDT", 20, "2026-03-10").unwrap()).await.unwrap();
        let receivables = account(&mut ctx, "1200").await;

        for (as_of, party, expected) in [
            (None, Some(&customer), &[("USD", 100, 100), ("USDT", 7_000_000, 70)][..]),
            (Some("2026-02-28"), Some(&customer), &[("USD", 100, 100), ("USDT", 5_000_000, 50)]),
            (Some("2026-02-28"), Some(&other), &[("USDT", 7_000_000, 70)]),
            (None, None, &[("USD", 100, 100), ("USDT", 14_000_000, 140)]),
            (Some("2026-01-09"), None, &[]),
        ] {
            let read = ctx.accounting.balances(&mut ctx.db, &receivables, as_of.map(day), party).await.unwrap();
            assert_eq!(expected, shape(&read), "{as_of:?} {party:?}");
        }
    }

    async fn a_statement_reads_a_fixed_currency_account_in_its_own_units(mut ctx: Ctx) {
        seed_wallets(&mut ctx).await;
        let customer = ctx.customer.clone();
        ctx.post(&deposit(&customer, "1", 5_000_000, 500)).await.unwrap();
        ctx.post(&deposit(&customer, "2", 2_000_000, 210)).await.unwrap();
        let wallet = account(&mut ctx, "2150").await;
        let units = |lines: &[StatementLine]| {
            lines.iter().map(|l| (l.currency.clone(), l.balance)).collect::<Vec<_>>()
        };

        let options = StatementOptions { party: Some(customer.clone()), ..Default::default() };
        let lines = statement(&mut ctx, "2150", "2026-03-01", "2026-03-31", options).await.unwrap();
        assert_eq!(vec![(Some("USDT".into()), 5_000_000), (Some("USDT".into()), 7_000_000)], units(&lines));
        let balance = ctx.accounting.balance(&mut ctx.db, &wallet, None, Some(&customer), None).await.unwrap();
        assert_eq!(balance.amount, lines.last().unwrap().balance);

        // Without a fixed currency, base amounts across currencies.
        let buy = draft("swap", "1", "convert", "2026-03-10", "Buy USDT").increase(usdt("1150", 1_000_000, 100));
        ctx.post(&buy.unwrap().decrease(("1100", 100)).unwrap()).await.unwrap();
        let cash = statement(&mut ctx, "1100", "2026-03-01", "2026-03-31", Default::default()).await.unwrap();
        assert_eq!(vec![(None, -100)], units(&cash));
    }
}

// PostingTest
db_tests! {
    async fn a_group_account_balance_is_refused_not_a_silent_zero(mut ctx: Ctx) {
        ctx.post(&sale("S1", 500, "2026-03-10")).await.unwrap();
        let group = account(&mut ctx, "1000").await;

        let balance = ctx.accounting.balance(&mut ctx.db, &group, None, None, None).await;
        assert_refused!(balance, InvalidArgument, "group account");
        let base_balance = ctx.accounting.base_balance(&mut ctx.db, &group, None, None).await;
        assert_refused!(base_balance, InvalidArgument, "group account");
        let march = statement(&mut ctx, "1000", "2026-03-01", "2026-03-31", Default::default()).await;
        assert_refused!(march, InvalidArgument, "group account");
    }
}
