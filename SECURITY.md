# Security

For a library that keeps books, wrong books are a security problem.

## Report a vulnerability

Please report it privately, not in a public issue: open the repository's Security tab and choose "Report a vulnerability" ([direct link](https://github.com/jd1378/general-ledger/security/advisories/new)). Say which version of the crate and of the database you use, what an attacker needs, what they gain, and how to repeat it. Leave out real ledger data, names and passwords. Please wait for a fixed version before you publish details.

Fixes go into the latest release.

Report privately anything that lets someone:

- read or write another ledger's data through the crate;
- take a `never_negative` balance below zero with an ordinary posting, or end a hold twice;
- store an entry that is unbalanced or incomplete, or write into a hard-closed period;
- change or delete posted rows on PostgreSQL with the application role described below;
- inject SQL, or make `verify()` pass over damage it should report.

What the next sections call a limit is known: a normal issue is fine.

## What protects the books

| Against | PostgreSQL | SQLite |
|---|---|---|
| A bug or a retry in code that uses the crate | the crate's checks | the crate's checks |
| Another program or a person writing SQL with the application's role | constraints and triggers protect posted entries and closed periods, not more (see below) | foreign keys and unique keys only; `verify()` finds many changes, not all |
| Someone with the owner's role, a superuser, or the SQLite file | nothing refuses it; `verify()` finds many changes, not all | the same |

`verify()` finds rows that break a rule, and hard-closed periods whose totals or number of entries changed. It does not find:

- a change that keeps every rule, in a period that is not hard-closed: the same new amount on both sides, for example;
- a change in a hard-closed period that keeps its totals: texts, documents, actors, dates within the period;
- an entry deleted with all its transfers from a period that is not hard-closed. With numbered entries that leaves a gap, unless it was the last one and the counter was lowered too;
- a hard close taken back with all its traces, or a hard-closed period deleted with everything in it;
- the type, code or `contra` flag of an account, the decimals of a currency or the timezone of a ledger rewritten: old reports then read differently;
- a period whose totals and checksum were both rewritten to match. The checksum is a plain hash, not a signature.

If you must be able to prove that nobody with full access changed anything, keep copies of the closed periods' certificates where that person cannot write.

Someone who writes SQL with the application's role on PostgreSQL cannot change or delete what was posted, but can still do harm:

- add an entry that takes a `never_negative` balance below zero, or one with the document type of a year-end close, which income statements leave out;
- close a period that lies in the future, and so end all posting in that ledger, or set a number counter to its end. Only the owner of the tables can undo these;
- write rows into the totals of an open period, so that its hard close fails.

`verify()` reports these, with four exceptions: a close of a period that has begun but not ended where `Config::allow_early_close` is on, a false year-end close that also copies the document id, the purpose, the date and the adjustment mark of a real one, a counter of your own documents (`next_number()`), and a balance that was below zero in the past and is not any more.

## Two roles on PostgreSQL

Whoever owns a table can switch its triggers off. So let one role own the tables and another one run the application. With the tables in a schema `books`, as a superuser:

```sql
create role books_owner login;
create role books_app login;
create schema books authorization books_owner;
alter role books_owner set search_path = books;
alter role books_app set search_path = books, public;
```

Run `general_ledger::install()` or your migration as `books_owner`, and then:

```sql
grant usage on schema books to books_app;
grant select, insert, update on all tables in schema books to books_app;
grant usage on sequence books.accounting_transfers_id_seq to books_app;
```

- The application may still call `install()` when it starts: with the tables there, it only looks.
- UPDATE is needed for row locks. The triggers still refuse to change an entry.
- `install()` checks that the tables and guards are there and switched on, not what a guard does: the owner can replace its function.
- Grant no DELETE to the application. `purge_ledger()` needs it, and so does deleting a currency: use a third role for these. A hard close needs it only when someone wrote rows into the totals of a period that is not closed: then it fails, and the third role can run it.
- Grant no TRUNCATE, REFERENCES or TRIGGER, and no CREATE on the schema. In a database that was created before PostgreSQL 15, everyone may create objects in `public`, also after an upgrade or a restore: if the tables are there, run `revoke create on schema public from public`.
- Do not let the application set `session_replication_role`, and do not run it as a superuser. Both get around the triggers.
- For reports, a role with SELECT is enough.

The setting `accounting.purge_ledger`, which `purge_ledger()` uses to get past the triggers, is not a permission: every role that may DELETE can set it. A purge leaves no trace, so write down in your application who ran it.

## On SQLite

Whoever can write to the file can change the books. Give the file to the application's user only. Close periods for good regularly, and consider numbered entries (`Config::numbering_enabled`), so that an entry deleted from the middle leaves a gap. Do not run SQL of others on the same connection: a temporary table named like one of the crate's takes its place.

## What your application has to do

- Decide who may post, reverse, close, purge, and see which ledger. The crate takes any ledger it is given.
- Keep error messages away from end users: they name accounts, documents, parties and amounts.
- Keep names, e-mail addresses and the like out of descriptions, memos and `meta`. They can be erased only with the whole ledger.
- Run `verify()` on a schedule and alert on what it finds.

## The code

The crate has no `unsafe` code (`#![forbid(unsafe_code)]`). With the feature `sqlite` it builds the SQLite library, which is written in C. Every value goes to the database as a bound parameter.
