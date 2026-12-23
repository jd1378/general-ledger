//! What every database test starts from, as tests/TestCase.php of the PHP package.
#![allow(dead_code, unused_imports, unused_macros)]

mod db;
pub mod race;
pub mod sql_log;

use std::sync::{Arc, Mutex};

use general_ledger::{
    Account, AccountChange, AccountType, Accounting, ChartAccount, Config, Entry, EntryDraft, EntryPreview, Ledger,
    LedgerChange, Line, NewLedger, PartyRule, Period, Reference, Result, Transfer,
};
use jiff::Timestamp;
use jiff::civil::Date;

pub use db::{Kind, TestDb, TestTx, with_db};

/// Declares tests that each run on SQLite and on PostgreSQL, on an empty database of their own.
///
/// `async fn name(mut db: TestDb) { ... }` becomes the tests `name::sqlite` and `name::postgres`. A test that takes a
/// [`Ctx`] finds the books of [`Ctx::new`] there.
macro_rules! db_tests {
    ($($(#[$meta:meta])* async fn $name:ident($($arg:tt)+) $body:block)*) => {$(
        $(#[$meta])*
        mod $name {
            use super::*;

            async fn body($($arg)+) $body

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn sqlite() {
                common::run(common::Kind::Sqlite, body).await;
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn postgres() {
                common::run(common::Kind::Postgres, body).await;
            }
        }
    )*};
}
pub(crate) use db_tests;

/// As [`db_tests`], for what only PostgreSQL has: two connections at once, triggers, isolation levels.
macro_rules! postgres_tests {
    ($($(#[$meta:meta])* async fn $name:ident($($arg:tt)+) $body:block)*) => {$(
        $(#[$meta])*
        mod $name {
            use super::*;

            async fn body($($arg)+) $body

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn postgres() {
                common::run(common::Kind::Postgres, body).await;
            }
        }
    )*};
}
pub(crate) use postgres_tests;

/// As [`db_tests`], for raw writes that PostgreSQL refuses by itself: its run does not list them, so it does not look
/// as if they ran.
macro_rules! sqlite_tests {
    ($($(#[$meta:meta])* async fn $name:ident($($arg:tt)+) $body:block)*) => {$(
        $(#[$meta])*
        mod $name {
            use super::*;

            async fn body($($arg)+) $body

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn sqlite() {
                common::run(common::Kind::Sqlite, body).await;
            }
        }
    )*};
}
pub(crate) use sqlite_tests;

/// What a test starts from.
pub trait Start: Sized + Send + 'static {
    fn start(db: TestDb) -> impl Future<Output = Self> + Send;
}

impl Start for TestDb {
    async fn start(db: TestDb) -> Self {
        db
    }
}

impl Start for Ctx {
    async fn start(db: TestDb) -> Self {
        Self::new(db).await
    }
}

pub async fn run<S: Start, F>(kind: Kind, body: impl FnOnce(S) -> F + Send + 'static)
where
    F: Future<Output = ()> + Send + 'static,
{
    with_db(kind, move |db| async move { body(S::start(db).await).await }).await;
}

/// The day `text` names.
pub fn day(text: &str) -> Date {
    text.parse().unwrap()
}

/// "2026-03-15 10:00:00", in UTC.
pub fn utc(text: &str) -> Timestamp {
    format!("{}Z", text.replace(' ', "T")).parse().unwrap()
}

/// Books in USD with a small chart, at 2026-03-15 10:00 UTC.
pub struct Ctx {
    pub db: TestDb,
    pub accounting: Accounting,
    pub ledger: Ledger,
    pub customer: Reference,
    now: Arc<Mutex<Timestamp>>,
}

impl Ctx {
    pub async fn new(mut db: TestDb) -> Self {
        general_ledger::install(&mut db).await.unwrap();
        let now = Arc::new(Mutex::new(utc("2026-03-15 10:00:00")));
        let clock = Arc::clone(&now);
        let accounting = Accounting::new(Config::default()).with_clock(move || *clock.lock().unwrap());
        for (code, decimals) in [("USD", 2), ("USDT", 6), ("EUR", 2)] {
            accounting.define_currency(&mut db, code, decimals, None).await.unwrap();
        }
        let new = NewLedger::new("Test books", "USD", day("2026-01-01"), "UTC");
        let ledger = accounting.create_ledger(&mut db, &new).await.unwrap();
        accounting.seed_chart(&mut db, &ledger, &chart()).await.unwrap();
        Self { db, accounting, ledger, customer: Reference::new("customer", 1), now }
    }

    pub fn is_postgres(&self) -> bool {
        self.db.kind() == Kind::Postgres
    }

    /// Stops the clock at another time.
    pub fn freeze_at(&self, now: &str) {
        *self.now.lock().unwrap() = utc(now);
    }

    /// Points the test ledger at another exchange account; allowed while its exchange account holds no transfer.
    pub async fn use_exchange_account(&mut self, code: Option<&str>) {
        self.change_ledger(LedgerChange::new().exchange_account(code)).await.unwrap();
    }

    /// Moves the test ledger's books start; allowed while no period is hard-closed and no entry would fall before it.
    pub async fn start_books_on(&mut self, start: &str) {
        self.change_ledger(LedgerChange::new().starts_on(day(start))).await.unwrap();
    }

    pub async fn change_ledger(&mut self, change: LedgerChange) -> Result<()> {
        self.ledger = self.accounting.update_ledger(&mut self.db, &self.ledger, &change).await?;
        Ok(())
    }

    pub async fn seed(&mut self, chart: &[ChartAccount]) {
        self.accounting.seed_chart(&mut self.db, &self.ledger, chart).await.unwrap();
    }

    pub async fn post(&mut self, draft: &EntryDraft) -> Result<Entry> {
        self.accounting.post(&mut self.db, &self.ledger, draft).await
    }

    pub async fn preview(&mut self, draft: &EntryDraft) -> Result<EntryPreview> {
        self.accounting.preview(&mut self.db, &self.ledger, draft).await
    }

    /// Reverses an entry on the date the crate chooses.
    pub async fn reverse(&mut self, entry: &Entry, reason: &str) -> Result<Entry> {
        self.accounting.reverse(&mut self.db, &self.ledger, entry, reason, None, None).await
    }

    pub async fn reverse_on(&mut self, entry: &Entry, reason: &str, date: &str) -> Result<Entry> {
        self.accounting.reverse(&mut self.db, &self.ledger, entry, reason, None, Some(day(date))).await
    }

    pub async fn transfers(&mut self, entry: &Entry) -> Vec<Transfer> {
        self.accounting.transfers(&mut self.db, entry).await.unwrap()
    }

    pub async fn soft_close(&mut self, key: &str) -> Result<Period> {
        self.accounting.soft_close_period(&mut self.db, &self.ledger, key, None).await
    }

    pub async fn hard_close(&mut self, key: &str) -> Result<Period> {
        self.accounting.hard_close_period(&mut self.db, &self.ledger, key, None).await
    }

    /// Posts the year-end close of a fiscal year into the account `into`.
    pub async fn close_year(&mut self, year: &str, into: &str) -> Result<Option<Entry>> {
        self.accounting.post_year_end_close(&mut self.db, &self.ledger, year, into, None).await
    }

    pub async fn reopen(&mut self, key: &str) -> Result<Period> {
        self.accounting.reopen_period(&mut self.db, &self.ledger, key, None).await
    }

    pub async fn account(&mut self, code: &str) -> Account {
        self.accounting.account(&mut self.db, &self.ledger, code).await.unwrap()
    }

    pub async fn change_account(&mut self, code: &str, change: AccountChange) -> Result<Account> {
        let account = self.account(code).await;
        self.accounting.update_account(&mut self.db, &account, &change).await
    }

    /// Natural balance of an account in the base currency.
    pub async fn bal(&mut self, code: &str) -> i64 {
        self.base_balance(code, None, None).await
    }

    pub async fn bal_at(&mut self, code: &str, as_of: &str) -> i64 {
        self.base_balance(code, Some(day(as_of)), None).await
    }

    pub async fn bal_of(&mut self, code: &str, party: &Reference) -> i64 {
        self.base_balance(code, None, Some(party)).await
    }

    async fn base_balance(&mut self, code: &str, as_of: Option<Date>, party: Option<&Reference>) -> i64 {
        let account = self.account(code).await;
        self.accounting.base_balance(&mut self.db, &account, as_of, party).await.unwrap()
    }

    /// How much an account holds of one currency.
    pub async fn units(&mut self, code: &str, currency: &str) -> i64 {
        let account = self.account(code).await;
        self.accounting.balance(&mut self.db, &account, None, None, Some(currency)).await.unwrap().amount
    }

    /// What `verify()` finds: "invariant: message". Empty for healthy books.
    pub async fn breaches(&mut self) -> Vec<String> {
        let report = self.accounting.verify(&mut self.db, None).await.unwrap();
        report.breaches.iter().map(|b| format!("{}: {}", b.invariant, b.message)).collect()
    }

    /// Another ledger with the accounts cash and sales.
    pub async fn other_ledger(&mut self, name: &str, timezone: &str) -> Ledger {
        let new = NewLedger::new(name, "USD", day("2026-01-01"), timezone);
        let ledger = self.accounting.create_ledger(&mut self.db, &new).await.unwrap();
        let chart = [
            ChartAccount::new("1100", "Cash", AccountType::Asset),
            ChartAccount::new("4000", "Sales", AccountType::Revenue),
        ];
        self.accounting.seed_chart(&mut self.db, &ledger, &chart).await.unwrap();
        ledger
    }

    pub async fn entry_count(&mut self) -> i64 {
        self.count("accounting_entries").await
    }

    pub async fn count(&mut self, table: &str) -> i64 {
        self.db.int(format!("select count(*) from {table}")).await
    }
}

pub fn chart() -> Vec<ChartAccount> {
    use AccountType::*;
    vec![
        ChartAccount::new("1000", "Assets", Asset).group(),
        ChartAccount::new("1100", "Cash", Asset).parent("1000"),
        ChartAccount::new("1200", "Receivables", Asset).parent("1000").parties(PartyRule::Required),
        ChartAccount::new("2300", "VAT payable", Liability),
        ChartAccount::new("3000", "Owner equity", Equity),
        ChartAccount::new("3900", "Retained earnings", Equity),
        ChartAccount::new("4000", "Sales", Revenue),
        ChartAccount::new("5000", "Expenses", Expense),
    ]
}

/// A draft for a document of a test.
pub fn draft(kind: &str, id: &str, purpose: &str, date: &str, description: &str) -> EntryDraft {
    EntryDraft::new(&Reference::new(kind, id), purpose, day(date), description).unwrap()
}

/// A cash sale of `amount` on `date`.
pub fn sale(id: &str, amount: i64, date: &str) -> EntryDraft {
    draft("test_sale", id, "issue", date, &format!("Sale {id}"))
        .increase(("1100", amount))
        .and_then(|d| d.increase(("4000", amount)))
        .unwrap()
}

/// An expense paid in cash.
pub fn expense(id: &str, amount: i64, date: &str) -> EntryDraft {
    draft("test_expense", id, "pay", date, &format!("Expense {id}"))
        .increase(("5000", amount))
        .and_then(|d| d.decrease(("1100", amount)))
        .unwrap()
}

/// Asserts that a call was refused with this kind of error, and a message that contains `$message` when one is given.
macro_rules! assert_refused {
    ($result:expr, $variant:ident) => {
        assert_refused!($result, $variant, "")
    };
    ($result:expr, $variant:ident, $message:expr) => {{
        match $result {
            Err(error @ general_ledger::Error::$variant(..)) => {
                let (message, wanted) = (error.to_string(), $message);
                assert!(message.contains(wanted), "{message:?} does not contain {wanted:?}");
            }
            other => panic!("expected {}, got {other:?}", stringify!($variant)),
        }
    }};
}
pub(crate) use assert_refused;
