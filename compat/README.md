# Comparison with the PHP package

This crate is a port of the PHP package `jd1378/laravel-accounting` and works on the same tables. The tools here run the same scenarios on both and show where they differ, and let both work on one database. They are not part of the published crate.

A scenario is a list of public operations with the time each one happens. A runner executes it on an empty database and prints what every operation returned or refused, then every accounting table. Ids are random, so they are replaced by names; everything else is compared as it is stored, fingerprints byte for byte.

## Scenario

One JSON object per line:

```json
{"name": "a sale", "config": {"numbering": true}, "ops": [
  {"op": "define_currency", "at": "2026-03-15T10:00:00.000100Z", "code": "USD", "decimals": 2},
  {"op": "create_ledger", "as": "L1", "name": "Acme", "base": "USD", "starts_on": "2026-01-01", "timezone": "UTC"},
  {"op": "seed_chart", "ledger": "L1", "chart": [{"code": "1100", "name": "Cash", "type": "asset"}, {"code": "4000", "name": "Sales", "type": "revenue"}]},
  {"op": "post", "ledger": "L1", "as": "e1", "source": ["doc", "1"], "purpose": "issue", "date": "2026-03-10", "description": "Sale", "lines": [{"up": "1100", "amount": 5}, {"up": "4000", "amount": 5}]}
]}
```

`at` is the clock in UTC; without it the clock stays. `as` names a ledger or an entry for later operations. An operation that names something an earlier refusal left out is reported as `{"skipped": name}`. `"only": "sqlite"` marks a scenario PostgreSQL cannot run. Dates are `YYYY-MM-DD`, amounts are integers in minor units, a model (`source`, `party`, `actor`, `owner`) is `[type, id]`, and `?` marks what may be left out.

`config`, and `set` of `configure`: `calendar` (`monthly`, `jalali`), `fiscal_year_start_month`, `exchange_account`, `max_line_amount`, `max_future_days`, `sequential_close`, `allow_early_close`, `numbering`, `series`.

| Operation | Fields |
|---|---|
| `configure` | `set` |
| `define_currency` | `code`, `decimals`, `name`? |
| `update_currency`, `delete_currency` | `code`, `set` (`name`, `decimals`) |
| `create_ledger` | `as`, `name`, `base`, `starts_on`, `timezone`, `owner`?, `calendar`?, `fiscal_year_start_month`?, `exchange_account`? |
| `update_ledger` | `ledger`, `set` (`name`, `owner`, `base_currency`, `timezone`, `starts_on`, `calendar`, `fiscal_year_start_month`, `exchange_account`) |
| `seed_chart` | `ledger`, `chart`: rows of `code`, `name`, `type`, `parent`, `postable`, `parties`, `fixed_currency`, `revaluable`, `never_negative`, `contra` |
| `update_account` | `ledger`, `account`, `set` (`name`, `parent`, `archived`, `meta`, `is_postable`, `parties`, `fixed_currency`, `contra`, `revaluable`, `never_negative`, `code`, `type`), `parent_of`? (the ledger of the parent) |
| `purge` | `ledger` |
| `post`, `preview` | `ledger`, `as` (post only), `source`, `purpose`, `date`, `description`, `lines`, `adjusting`?, `actor`?, `meta`? |
| `reverse` | `ledger`, `as`, `entry`, `reason`, `actor`?, `date`? |
| `hold_place` | `ledger`, `as`, `source`, `from`, `held_in`, `amount`, `party`?, `currency`?, `base`?, `description`?, `actor`?, `from_of`? (the ledger of `from`) |
| `hold_settle` | `ledger`, `as`, `source`, `paid_from`, `paid_base`?, `description`?, `actor`? |
| `hold_release` | `ledger`, `as`, `source`, `description`?, `actor`? |
| `hold_status` | `ledger`, `source` |
| `next_number` | `ledger`, `series`, `scope` |
| `prepare_periods` | `ledger`, `from`, `to` |
| `soft_close`, `reopen`, `hard_close` | `ledger`, `key`, `actor`? |
| `revalue` | `ledger`, `as`, `date`, `rates`, `values`?, `actor`?. The callback returns `values["1150/USDT"]`, or else units * numerator / denominator of `rates["USDT"]`, cut towards zero |
| `year_end_close` | `ledger`, `as`, `year`, `retained`, `actor`? |
| `balance` | `ledger`, `account`, `as_of`?, `party`?, `currency`? |
| `balances`, `base_balance` | `ledger`, `account`, `as_of`?, `party`? |
| `trial_balance` | `ledger`, `as_of`? |
| `income_statement` | `ledger`, `from`, `to` |
| `statement` | `ledger`, `account`, `from`, `to`, `party`?, `currency`?, `detailed`? |
| `verify` | `ledger`? (all without it), `summary`? (only how many breaches of each kind) |
| `period_key` | `ledger`, `date` |
| `allocate` | `total`, `weights` |
| `transaction` | `ops`, `rollback`?, `isolation`? (PostgreSQL only): the operations in one transaction of the caller |
| `raw` | `sql`, `renames`?: SQL around the package with triggers and foreign keys off, to plant what `verify` must find. `{e1}`, `{L1/1100}` and `{L1/2026-03}` stand for ids |
| `foreign_keys` | `on` (SQLite only) |

Two changes have no call of their own in the PHP package, so its runner writes the columns an application would: `owner` sets `owner_type` and `owner_id`, as `owner()->associate()` does, and `archived` sets `archived_at`, unless the account is archived already.

A line is `{"up": code, "amount": n}` or `{"down": code, "amount": n}` with `party`, `currency`, `base`, `memo` and `of` (the ledger of the account) as needed, or `{"gain": currency, "base": n}` or `{"loss": currency, "base": n}`.

## Output

One line per scenario: `{"name", "results", "tables"}`. A refusal is `{"error": class, "message": text}`, with `account`, `currency`, `party`, `lowest` and `date` for `InsufficientBalance`. A database error is `{"error": "Database", "driver_message": text}`; the text is not compared.

An account is named `L1/1100`, a period `L1/2026-03`, a transfer `e1#2` (entry and seq). Two hashes are taken over ids, a reversal's fingerprint and a period's checksum: the runner computes them again and prints `verified` or `wrong`. Times that the PostgreSQL triggers stamp are printed as `database clock`. Breaches of one check are sorted by message.

A refusal is compared by its class and by its data, not by its words. The comparison lists where the words part, once per kind, so that a person can see that the same rule spoke.

Two results only one side gives: `{"untypable": reason}` where the crate has no way to write the call (it counts as a refusal, so PHP must have refused too), and `cut_short: true` where PDO stopped reading on SQLite without an error.

A scenario may also begin or end in the middle of the books:

- `"keep": true` returns `state` (what the names stand for, the settings and the clock) instead of `tables`, and with `"export": true` the stored `rows` too (PHP only).
- `"state"` goes on from there. PHP then keeps the database as it is.
- `"rows"` fills the empty tables first (Rust only).

## Tools

The PHP side needs PHP 8.4 with `pdo_sqlite`, `pdo_pgsql` and `intl`, and a copy of the PHP package with its `vendor` folder (`--package`). Nothing is written there. A database is emptied before every scenario, so its name must contain `test`.

```sh
cd compat/php
php handwritten.php --package=$PHP_PACKAGE > scenarios.jsonl           # Handwritten.php; --big for the long ones
php generate.php --package=$PHP_PACKAGE --seeds=1-200 >> scenarios.jsonl  # random ones, the same for the same seed

# The same on both sides, then every difference. Both take --database=postgres://user:password@host:port/some_test.
php run.php --package=$PHP_PACKAGE < scenarios.jsonl > php.jsonl
cargo run --example compat -- run < scenarios.jsonl > rust.jsonl
cargo run --example compat -- compare scenarios.jsonl php.jsonl rust.jsonl   # --all: not only the first of each scenario
```

What `compare` lets pass is in `rust/comparison.rs`, one exception for each deliberate difference in PORTING.md that a scenario reaches. It prints how often each was used.

PHP and Rust in turns on one database, each going on in the books the other wrote. `replays` adds every posting once more at the end: the side that did not write the entry must find it, not write it again and not call it a conflict. Then both sides run `verify` and both print the tables. The expected result is that of PHP alone:

```sh
cargo run --example compat -- replays scenarios.jsonl php.jsonl > turns.jsonl
php run.php --package=$PHP_PACKAGE < turns.jsonl > php-alone.jsonl
cargo run --example compat -- alternate --database=/tmp/turns_test.sqlite --first=php --php="php run.php --package=$PHP_PACKAGE" < turns.jsonl > in-turns.jsonl
cargo run --example compat -- compare turns.jsonl php-alone.jsonl in-turns.jsonl
```

`--first` is the side that creates the tables.

## Recorded results

`tests/compat.rs` runs without PHP. It replays `tests/fixtures/compat.jsonl`: a choice of the scenarios with what PHP did, and books PHP wrote half of, which the crate goes on with. After a change of the scenarios or of the PHP package, record it again and look at the diff:

```sh
compat/record.sh $PHP_PACKAGE postgres://user:password@host:port/some_test
```

Never record to make a test pass: a difference is a mistake in the crate, or it belongs in PORTING.md.

## Coverage

Which lines of the PHP package the scenarios reach:

```sh
php coverage.php instrument --package=$PHP_PACKAGE --dir=/tmp/coverage
php run.php --package=$PHP_PACKAGE --src=/tmp/coverage/src --hits=/tmp/coverage/hits-1.json < scenarios.jsonl > /dev/null
php coverage.php report --package=$PHP_PACKAGE --dir=/tmp/coverage
```

## Differences between the databases

The same scenario may end differently on SQLite and PostgreSQL in PHP too, so compare runs on the same kind of database. PostgreSQL refuses most `raw` tampering by its CHECK constraints and lets only READ COMMITTED transactions write. A sum past 64 bits is `Overflow` on PostgreSQL and `Database` on SQLite.
