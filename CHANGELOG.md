# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

Besides the Rust API, these are part of what a version number promises:

- **The tables.** A release that changes them says so here and brings the SQL for books that exist already.
- **Fingerprints.** An entry posted by an older version is still recognised when it is posted again.
- **Exit codes** of `InvariantReport::exit_code()`.

A minor release may add a check to `verify()`, refuse input that would have made wrong books, or need a newer Rust version. It is listed here.

## [1.0.0] - 2026-12-23

First version.

- Posting: lines that go up or down, stored as balanced transfers; one entry per document and purpose; previews, reversals and adjusting entries.
- Several currencies with integer amounts, an exchange account that is filled in for you, and revaluation.
- Accounts that never go negative, and holds that end exactly once.
- Soft close, reopening, final hard close with stored totals, and a year-end close that can be run again. Gregorian and Persian months, and calendars of your own.
- Balances, trial balance, income statement, a journal in pages, and account statements that are read as a stream.
- `verify()` for the books, with checks of your own.
- Gapless numbers for entries and for your documents.
- PostgreSQL 15 or newer with triggers that guard the tables, and SQLite with foreign keys.
- The same tables as the PHP package jd1378/laravel-accounting, 1.0 and 1.1, and the rules of 1.1.
