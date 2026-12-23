# general-ledger

A double-entry accounting core for Rust applications that keep their data in PostgreSQL or SQLite. It is a library, not a service: it adds its tables to your database and writes in your transactions, so an invoice and its journal entry are saved together or not at all.

It is for you if your application moves money (invoices, orders, payouts, user wallets) and somebody will one day ask why a balance is what it is. You bring the documents and the chart of accounts. The crate keeps the books and refuses what would make them wrong:

- **You write what happened, not debits and credits.** A line says that an account goes up or down. The ledger knows each account's type, picks the side, and refuses an entry that does not balance.
- **A retry posts once.** An entry is identified by the document it comes from and a purpose. The same lines again return the stored entry; different lines are refused.
- **Posted entries stay as they are.** A mistake is corrected by a mirrored entry. On PostgreSQL the database itself refuses every other change.
- **Periods close.** After a soft close only adjusting entries get in. A hard close is final and stores the totals, so a later change shows.
- **Integers only.** Amounts are `i64` in minor units (cents). With several currencies, each line also says what it is worth in the ledger's base currency. You convert; the ledger never sees a rate.
- **Accounts that never go negative**, where you ask for it, also when two withdrawals race. And holds, for money that is about to leave.
- **Reports and checks:** balances, trial balance, income statement, account statements, and `verify()`, which looks for rows that break the rules.

## First example

This is a complete program. It keeps its books in memory, so it needs no database server.

```rust
use general_ledger::{
    Accounting, AccountType, ChartAccount, Config, EntryDraft, Line, NewLedger, PartyRule, Reference,
};
use jiff::civil::date;
use sqlx::{Connection, SqliteConnection};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
    general_ledger::install(&mut conn).await?;

    // Once per set of books: a currency with 2 decimals, a ledger that starts on 1 January, and its accounts.
    let accounting = Accounting::new(Config::default());
    accounting.define_currency(&mut conn, "USD", 2, None).await?;
    let new = NewLedger::new("Acme Ltd", "USD", date(2026, 1, 1), "America/Toronto");
    let ledger = accounting.create_ledger(&mut conn, &new).await?;
    let chart = [
        ChartAccount::new("1100", "Bank", AccountType::Asset),
        ChartAccount::new("1200", "Receivables", AccountType::Asset).parties(PartyRule::Required),
        ChartAccount::new("2300", "Sales tax payable", AccountType::Liability),
        ChartAccount::new("4000", "Sales", AccountType::Revenue),
    ];
    accounting.seed_chart(&mut conn, &ledger, &chart).await?;

    // Invoice 42: customer 7 owes $110.00, of which $10.00 is tax.
    let (invoice, customer) = (Reference::new("invoice", 42), Reference::new("customer", 7));
    let issued = EntryDraft::new(&invoice, "issue", date(2026, 3, 10), "Invoice 42")?
        .increase(Line::new("1200", 11_000).party(&customer))?
        .increase(("4000", 10_000))?
        .increase(("2300", 1_000))?;
    let entry = accounting.post(&mut conn, &ledger, &issued).await?;

    // The same document again, after a timeout for example, writes nothing.
    let again = accounting.post(&mut conn, &ledger, &issued).await?;
    assert_eq!(entry.id, again.id);

    // The customer pays. A payment is a document of its own.
    let paid = EntryDraft::new(&Reference::new("payment", 1), "receive", date(2026, 3, 20), "Payment for invoice 42")?
        .increase(("1100", 11_000))?
        .decrease(Line::new("1200", 11_000).party(&customer))?;
    accounting.post(&mut conn, &ledger, &paid).await?;

    let bank = accounting.account(&mut conn, &ledger, "1100").await?;
    let receivables = accounting.account(&mut conn, &ledger, "1200").await?;
    assert_eq!(11_000, accounting.balance(&mut conn, &bank, None, None, None).await?.amount);
    assert_eq!(0, accounting.balance(&mut conn, &receivables, None, Some(&customer), None).await?.amount);
    assert!(accounting.verify(&mut conn, None).await?.ok());
    Ok(())
}
```

"Up" means what it says for every type of account: more of an asset, more of a debt, more revenue, more of an expense. When you are not sure what an entry will do, `preview()` shows the lines and transfers without writing them.

An event that can happen twice (a payment, a monthly fee) needs a document of its own, or the occurrence in its purpose (`fee-2026-02`). The date is not part of an entry's identity.

## Install

```toml
[dependencies]
general-ledger = { version = "0.1", default-features = false, features = ["postgres"] }
jiff = "1"
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "tls-rustls"] }
```

The features `postgres` and `sqlite` are both on by default; name the one you need and the other is not compiled. The calls take sqlx's connections, so your sqlx has to be 0.9 too. The crate chooses no async runtime and no TLS: your own `sqlx` dependency does.

The first example needs the feature `sqlite`, and `cargo add tokio --features macros,rt-multi-thread`.

The oldest supported Rust version is the `rust-version` in `Cargo.toml`.

### Create the tables

Either call `general_ledger::install(&mut conn)` when your application starts or is deployed. It creates the tables unless they are there, may run from several processes at once, and refuses a schema of which a part is missing or switched off. On PostgreSQL it looks in every schema of the `search_path`. Call it on a connection, or in a transaction with the level READ COMMITTED. Or copy the script `POSTGRES_SCHEMA` or `SQLITE_SCHEMA` into your own migrations.

In production on PostgreSQL, let one role own the tables and another one run the application. The owner of a table can switch its triggers off, so without this the guards stop mistakes but not a bypass. [SECURITY.md](SECURITY.md) has the grants.

## Transactions

Every call takes a connection: your transaction, or a connection of its own when the call stands alone. Post in the transaction that saves the document. A call that writes uses a savepoint inside it, so after a refusal your transaction can go on.

Two transactions can get in each other's way, and the database then ends one of them. Run that one again from the start: `Error::is_retryable()` tells when.

```rust,no_run
use general_ledger::{Accounting, Entry, EntryDraft, Ledger, Result};
use sqlx::PgPool;

async fn issue(pool: &PgPool, accounting: &Accounting, ledger: &Ledger, draft: &EntryDraft) -> Result<Entry> {
    let mut attempt = 1;
    loop {
        match try_issue(pool, accounting, ledger, draft).await {
            Err(e) if e.is_retryable() && attempt < 3 => attempt += 1,
            result => return result,
        }
    }
}

async fn try_issue(pool: &PgPool, accounting: &Accounting, ledger: &Ledger, draft: &EntryDraft) -> Result<Entry> {
    let mut tx = pool.begin().await?;
    sqlx::query("update invoices set issued = true where id = $1").bind(42).execute(&mut *tx).await?;
    let entry = accounting.post(&mut tx, ledger, draft).await?;
    tx.commit().await?;
    Ok(entry)
}
```

- Open transactions with sqlx's `begin()`, not with a `BEGIN` of your own: sqlx would not know about it, and the call would commit your transaction.
- When you stop waiting for a call (a timeout around it, `select!`), roll your transaction back. sqlx may have ended it already without an error, and `commit()` would not tell. That `rollback()` may fail with "savepoint does not exist": nothing is saved then either. The locks stay until the connection is used again or goes back to its pool. A timeout around the whole transaction is safe.
- Keep PostgreSQL's default isolation level, READ COMMITTED. Closing and reopening periods, revaluation, the year-end close, ending a hold, creating a period, purging a ledger, changing the rules of an account or ledger and reversing a revaluation refuse any other. A posting also works under REPEATABLE READ if its period exists already (`prepare_periods()`), but then it fails and has to be retried more often, also after a unique violation (`Error::is_unique_violation()`).
- Keep transactions short. A close waits for every posting in flight in its ledger. New ones can still get ahead of it while it waits; once it runs, they wait for it. So close at a quiet time.

## The two databases

| | PostgreSQL 15 or newer | SQLite |
|---|---|---|
| All operations, reports and `verify()` | yes | yes |
| Foreign keys: an entry, its accounts and its period belong to one ledger | yes | yes |
| One entry per document and purpose | yes | yes |
| Row checks: every stored transfer balances | yes | no, `verify()` finds such rows |
| Triggers: rows cannot be changed or deleted, entries are complete, closed periods stay closed | yes | no, `verify()` finds many such changes |
| Writers | postings to one ledger run side by side | one at a time |

Both keep correct books as long as everything is written through the crate. The difference is what happens when something else writes to the tables: PostgreSQL refuses it, SQLite does not.

On SQLite a posting refuses a connection without the pragma `foreign_keys`, which sqlx switches on. If your transaction reads before it writes, open it with `begin_with("BEGIN IMMEDIATE")`: SQLite cannot turn a read into a write once another connection has written, and fails.

## More

```rust,no_run
# async fn example(
#     accounting: general_ledger::Accounting,
#     ledger: general_ledger::Ledger,
#     entry: general_ledger::Entry,
#     conn: &mut sqlx::PgConnection,
# ) -> general_ledger::Result<()> {
use general_ledger::{NewHold, Reference};
use jiff::civil::date;

// Correct a mistake: a mirrored entry. Then post the right one under another purpose.
let clerk = Reference::new("user", 3);
accounting.reverse(&mut *conn, &ledger, &entry, "Wrong customer", Some(&clerk), None).await?;

// Set money aside for a withdrawal, then send it or give it back. A hold ends once, also when two requests race.
let (withdrawal, user) = (Reference::new("withdrawal", 9), Reference::new("user", 7));
let holds = accounting.holds(&ledger);
holds.place(&mut *conn, &withdrawal, &NewHold::new("2150", "2160", 5_000).party(&user)).await?;
holds.settle(&mut *conn, &withdrawal, "1100", None, None, None).await?;

// A month is over: from now on it takes adjusting entries only. reopen_period() undoes this. Months close in order.
accounting.soft_close_period(&mut *conn, &ledger, "2026-11", Some(&clerk)).await?;
// The year is over: revenue and expenses move to retained earnings. Then its months close for good, the first one first.
accounting.post_year_end_close(&mut *conn, &ledger, "2026", "3900", Some(&clerk)).await?;
accounting.hard_close_period(&mut *conn, &ledger, "2026-01", Some(&clerk)).await?;

let year = accounting.income_statement(&mut *conn, &ledger, date(2026, 1, 1), date(2026, 12, 31)).await?;
println!("{}", year.net_income()?);
# Ok(())
# }
```

The documentation of `Accounting` covers these and the rest: several currencies and revaluation, gapless numbers, fiscal years that start in another month, Persian months or a calendar of your own, and checks of your own for `verify()`.

Run `verify()` every day and alert on what it finds, but not while a migration changes the tables: on PostgreSQL the migration would wait for it, and postings for the migration. `examples/verify.rs` is a small program for that, with an exit code per severity.

## What it does not do

- **No permissions.** It does not know who may post, reverse, close or purge, nor which user may see which ledger. An `actor` is recorded where you give one.
- **No conversion and no rates.** It stores what you say an amount is worth.
- **No opinion on accounting.** It does not choose accounts, compute tax or tell which standard applies.
- **No documents.** Invoices, payment matching, bank reconciliation, approval steps and accrual schedules belong to your application, on top of `post()`.
- **No balance sheet report.** The trial balance holds its figures; the layout is yours. Take the result that is not closed yet from its revenue and expense rows, not from `income_statement()`: that one leaves the year-end close out, so a closed year would count twice. Reports do not add up group accounts.
- **No personal data, please.** Descriptions and memos cannot be erased except with the whole ledger. Keep names in your own tables and give the ledger a key.

## Relation to laravel-accounting

The crate is a port of the PHP package [jd1378/laravel-accounting](https://github.com/jd1378/laravel-accounting) and uses the same tables, rules and fingerprints, so both can work on the same books. You need to know nothing about it to use the crate.

## Further reading

- [ARCHITECTURE.md](ARCHITECTURE.md): how it is built, and why.
- [SECURITY.md](SECURITY.md): what the guards protect against, the database roles, and how to report a vulnerability.
- [CHANGELOG.md](CHANGELOG.md)

## License

[MIT](LICENSE)
