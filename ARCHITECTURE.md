# Architecture

How the crate is built and why. To use it, start with [README.md](README.md).

## Layers

| Folder | What is in it | May use |
|---|---|---|
| `src/domain/` | Types and rules without I/O: drafts, how lines become transfers, calendars, fingerprints, 64-bit arithmetic that refuses to overflow | itself |
| `src/db/` | All the SQL, and the schema in `src/db/schema/` | domain |
| `src/service/` | The operations, as methods of `Accounting`: locks, checks and writes in the right order | domain, db |

`src/lib.rs` lists what is public. `Conn` in `src/db/mod.rs` is a borrowed connection to either database. Each statement is written once for both, and the few differences (row locks, lists as parameters, sort order of text) are small methods there. Values are always bound parameters.

## What is stored

An application writes lines ("receivables up 110, sales up 100, tax up 10"). The crate stores transfers: each row moves one positive amount from one account to another, on the same date, in one currency. So every row balances by itself, and a sum over any set of rows does too. A journal stored as separate debit and credit rows can lose one of them; this one cannot.

| Table | Holds |
|---|---|
| `accounting_currencies` | Codes and their decimals, which are fixed once used |
| `accounting_ledgers` | One set of books each: base currency, timezone, books start, calendar |
| `accounting_accounts` | The chart: type, and rules such as "needs a party" or "never negative" |
| `accounting_periods` | Months (or your calendar's periods) and whether they are open, soft-closed or closed |
| `accounting_entries` | One row per event: date, text, source document, purpose, fingerprint, how many transfers it has |
| `accounting_transfers` | The amounts. The view `accounting_transfer_sides` shows each one from both accounts |
| `accounting_period_balances` | The certificate of a hard close: totals per account, currency and party |
| `accounting_sequences` | Gapless counters |
| `accounting_balance_locks` | One small row to lock per balance that may not go negative |

No balance is stored. It is the certificates of the closed periods plus the transfers since. Closing periods therefore keeps balances fast.

## Triggers: why the database checks again

The crate checks everything before it writes, to give a clear error. The database checks again because it sees every writer: a script, a console, another program, a later bug in this crate. On PostgreSQL these guards are in `src/db/schema/postgres.sql`:

- CHECK constraints: amounts are positive, both sides differ, a base-currency row is worth its own amount.
- Foreign keys over two or three columns: a transfer's entry, its accounts and its date belong to the same ledger and the same entry.
- Triggers: rows are never updated or deleted, accounts and entries follow their rules, nothing gets into a closed period, a close stores totals that match the rows.
- A trigger that waits for the end of the transaction: an entry must then have as many transfers as it says, so half an entry cannot commit.

SQLite has the foreign keys and unique keys only. The rest is found afterwards by `verify()`, or not at all: see [SECURITY.md](SECURITY.md).

Every guard function has a fixed `search_path`, so a table of the same name in another schema cannot take the place of the real one.

## Fingerprints: why a retry is safe

`(ledger, source document, purpose)` is a unique key. When a posting finds its key taken, it must tell a retry from a mistake. For that, each entry stores a SHA-256 hash of its lines: direction, account, currency, amounts, party, exchange results, and whether it is an adjusting entry. The same hash means a retry, which returns the stored entry. Another hash is `Error::IdempotencyConflict`.

Date, text, `meta` and actor are not part of the hash: a retry after midnight or by another worker is still a retry.

If two transactions post the same key at once, the unique key lets one win. The other rolls back its savepoint, reads the winner and compares.

## Locks

Every writer takes its locks in this order, so two of them cannot wait for each other:

1. the ledger row. Postings share it. Closing, reopening, revaluation, the year-end close, a purge and a change of settings take it alone;
2. the accounts of the entry, shared (a change of an account's rules takes the account alone);
3. the entry that is reversed. A hold's outcome locks the entry that placed the hold, before the accounts;
4. the counters, when entries are numbered or a fiscal year gets its first entry;
5. the period row, when it has to be created;
6. the rows in `accounting_balance_locks` of balances that go down and may not go negative, in sorted order.

This means:

- Postings to one ledger run side by side. They wait for each other only on the same `never_negative` balance, on a reversal of the same entry, on the creation of a period, on the first entry of a fiscal year, and when entries are numbered.
- A close waits for the postings in flight, and then sees all of them. New postings can keep getting ahead of it, so run it at a quiet time, or set `lock_timeout` and try again later.
- A transaction that posts several entries can still deadlock with another one like it. The database ends one of them: run it again (`Error::is_retryable()`).
- `prepare_periods()`, run ahead of time by a scheduled job, removes step 5 from postings.

The check that a balance stays above zero comes after the write and under the lock, for the entry's date and every later one. A deposit dated next week does not pay for a withdrawal today.

### Isolation

What waits for a lock and then reads must see what was committed while it waited. READ COMMITTED does; a REPEATABLE READ snapshot is older than the wait. So the operations that depend on it refuse any other level. A posting under REPEATABLE READ is safe in another way: a close, a revaluation and a year-end close write a new version of the ledger row, so a posting with an older snapshot fails with a serialization error and is run again.

SQLite has one writer at a time. The crate opens its own transactions there with `BEGIN IMMEDIATE`, so they wait for the write lock at the start.

## Several currencies

A transfer has two amounts: units of its own currency, and what they are worth in the ledger's base currency. An entry must balance in both. When it exchanges one currency for another, the crate adds rows on the ledger's exchange account so that each currency balances by itself. A difference of one minor unit per converted line is taken as rounding; more than that is refused, so a mistyped amount is not booked as a profit.

`revalue()` brings the base value of what is held up to a new rate, and `post_year_end_close()` moves the result of a year to retained earnings. Both post only what is still missing, so they can be run again.

## Holds

A hold is an ordinary entry that moves money to a second account, with the held document as the party. Settling or releasing it is another entry. Both outcomes have the same key, so the unique key allows one of them.

## Compatibility

The tables, the texts in them and the fingerprints are those of the PHP package `jd1378/laravel-accounting`. `tests/schema.rs` in the repository compares the installed schema with a dump of the original. Changing what goes into a fingerprint, or how it is written, would turn every retry of an older entry into a conflict.

## Tests

The published package leaves the tests and `PORTING.md` out; they are in the repository.

- `tests/common/`: a test declared with `db_tests!` runs on both databases, each time in books of its own. SQLite runs in memory.
- `tests/postgres_guards.rs`: attacks the tables with raw SQL and checks which guard refuses, and races two connections.
- PostgreSQL tests need `DATABASE_URL_TEST`. Without it they pass without running, and a note says so. Each one works in a schema of its own and drops it. The role must be a superuser: some tests switch the triggers off to plant damage for `verify()`.

`PORTING.md` maps the tests to those of the PHP package.

## Limits

- A hard close is final. A period cannot be opened again after it.
- `revalue()` reads the whole history of the accounts it measures, and postings to the ledger wait meanwhile.
- `verify()` reads the whole history too. Run it at a quiet time.
- An account that every posting decreases should not be `never_negative`: each check adds up that balance since the last hard close.
- A change of an account's name, group or `meta` leaves no history.
- A sum past 64 bits is an error, never a wrong number.
