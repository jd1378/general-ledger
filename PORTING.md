# Porting

Every test function of the PHP package, and the Rust test that asserts the same. The Rust test has the name in the first column (the PHP name without `test_`). "open" means not ported yet: nothing in this file may say more than what runs.

Tests run on SQLite and on PostgreSQL unless a note says otherwise.

## Deliberate differences

- **A sum past 64 bits is an error on both databases** (`Error::Overflow`). On SQLite, PHP's `fetchAll()` raises nothing when the sum of a later row overflows: it returns the rows before it. The PHP package then answers with part of a report (a trial balance of one account with `balanced: false`, seen with PHP 8.4.28 and SQLite 3.46.1), and a check of `verify()` that stopped this way counts as passed. PHP's revaluation and year-end close post from the same partial rows; this crate refuses them. When the first row overflows, and on PostgreSQL, PHP throws too. Test: `a_sum_past_64_bits_is_an_error_not_a_partial_report`.
- `verify()` takes ledger ids. An id that does not exist is a finding (`unchecked`, exit code 3), where the PHP command refuses by itself. The built-in checks always run and cannot be registered a second time.
- An account whose stored `parties` is not a rule the package knows is refused by `account()`, `accounts()` and everything that needs its rules. PHP reads such an account and only fails when it looks at the rule. Only a raw write can store one, and only on SQLite: PostgreSQL has a constraint for it. The trial balance and the income statement still show the account, and `verify()` reports it.
- In the same way, an account of an unknown type and a period of an unknown status are refused by every call that reads them, also the trial balance once the account has a balance, and a posting into that period. PHP shows the one in its reports until it has a balance, fails with a `ValueError` then, and posts into the other. The same goes for a stored date or time that is none, or is past the year 9999: a call that reads the row fails, also when it does not need that column. These too take a raw write.
- `verify()` finds what the PHP package passes over: entries whose period is gone, transfers moved to a ledger that does not exist, accounts whose ledger is gone, ordinary entries with the document type of a year-end close (unless they copy its document id and purpose too), and, unless `allow_early_close` is on, a hard close of a period that has not ended. A ledger whose row cannot be read is reported as unchecked, and the others are still checked. Tests: `tests/damage.rs`.
- A party, an actor or an owner with an empty type is refused, as one with an empty id is. PHP takes a model with an empty morph type there, which no real model has. Test: `a_party_or_actor_without_a_type_is_refused`.
- As of 9999-12-31 on SQLite, balances use the certificates of closed periods, as they do on PostgreSQL. PHP compares that date with "10000-01-01" as text there and reads every row instead. The answers are the same unless the books were changed by hand.
- A date before the Persian calendar is refused with "The Persian calendar starts on 0622-03-21", the first day both packages take. The PHP package's text says 0622-03-22. This changes the text that `a_date_before_the_persian_calendar_is_named_as_the_reason` looks for.
- A series has no NUL byte, also the one that numbers entries (`Config::numbering_series`), and neither has a new name of a currency. PHP does not check these two; PostgreSQL then cuts the text there. Test: `a_nul_byte_is_refused_where_the_php_package_takes_it`.
- Any other text with a NUL byte is refused on PostgreSQL before it reaches the server, which would fail the whole transaction. SQLite finds nothing under it. Test: `a_nul_byte_does_not_fail_the_callers_transaction`.
- `update_ledger()` checks a new owner as `create_ledger()` does: it has a type and a key, neither too long nor with a NUL byte. PHP checks an owner only in `createLedger()`. A later one is stored as it is; on PostgreSQL a long one fails there, and one with a NUL byte is cut. Test: `a_new_owner_is_checked_as_the_first_one_is`.
- The names of timezones are those of the tz database the application runs with, spelled exactly, with an area ("Europe/Berlin") or "UTC". PHP takes the names its own copy lists and leaves out some old aliases, which this crate takes.
- `Holds::status()` refuses a document whose type or key has a NUL byte, as the other calls on a hold do. PHP does not check it there: on PostgreSQL its driver cuts the text at that byte, so the answer is about another document. Test: `a_nul_byte_is_refused_wherever_text_is_stored_or_looked_up`.
- `meta` is an object, at most 127 levels deep. PHP also takes a list, and 512 levels. An entry PHP wrote with a deeper one cannot be read or reversed here. An account with one cannot be read or changed, but postings, holds, closes and reports go on. Test: `nothing_but_the_account_itself_depends_on_its_meta`. The crate stores its keys in alphabetical order, PHP in the order given. No fingerprint covers `meta`.
- A report on a ledger that is not in the database (`trial_balance()`, `income_statement()`, `journal()`, the balances and the statement) is refused with `LedgerNotFound`. PHP answers with zeros, for a ledger that was purged. There a model knows its connection; here the connection comes with each call, so a ledger of one tenant can meet the database of another. The same calls read the account again, where PHP uses the sign of the model it is given. Tests: `tests/misuse.rs`.
- The bounds a calendar gives for a period and for a fiscal year are checked against its keys. PHP trusts them: with a last day as the end, that day's entries count twice after a close, a walk over the periods does not end, and a year-end close leaves that day out for good. Tests: `a_calendar_with_wrong_bounds_is_refused_by_name`, `a_calendar_with_wrong_years_is_refused_by_name`.
- The outcome of a hold is not dated before its placement, also when the clock of this host is behind. PHP dates it today. Test: `a_hold_does_not_end_before_it_was_placed`.
- The fingerprint of an entry is made with the base currency the ledger has when the entry is written, also when the caller loaded the ledger before a change of it. PHP uses the caller's, and a retry with the ledger loaded again is then a conflict. Test: `a_ledger_loaded_before_a_change_of_its_base_currency_retries_the_same_entry`.
- `delete_currency()` refuses to run on SQLite without foreign keys, and leaves the caller's transaction usable when the currency is in use. PHP deletes it in the first case, and on PostgreSQL loses the caller's transaction in the second. Tests: `a_refused_delete_of_a_currency_leaves_the_callers_transaction`, `a_used_currency_is_not_deleted_without_foreign_keys`.
- A call that writes, and `verify()`, are refused inside a transaction that SQLite has rolled back by itself. PHP then commits the entry alone. Tests: `an_entry_is_not_saved_when_sqlite_rolled_its_transaction_back`, `a_transaction_that_sqlite_rolled_back_is_named`.
- The balance of a party whose type has a colon is zero. PHP answers with that of another party once a period is closed. Test: `a_party_with_a_colon_in_its_type_has_no_balance`.
- Printed, an error is one line, cut after 4,000 characters, with control characters escaped. The text in the error is as it was built.
- `preview()` reads the ledger as it is stored, as posting does, and refuses one that is gone with `LedgerNotFound`. PHP uses the model it was given. Test: `a_preview_shows_what_posting_would_store`.
- `Holds::place()` reads its two accounts as they are stored, also when it is given an `Account`. PHP looks at the rules of the model it was given.
- `update_account()` and `update_ledger()` apply a change to the row as it is after the wait for its lock. PHP writes the changed columns of a model that may have been read earlier.
- `AccountChange::archived(true)` on an archived account keeps the time it was archived. In PHP the application writes `archived_at` itself. Test: `an_archived_account_keeps_the_time_it_was_archived`.
- `created_at` and `updated_at` of ledgers and accounts are written and read in UTC. PHP writes them in the timezone of the application (`app.timezone`): in books it wrote with another one, they are off by the difference. No other time is.
- `update_ledger()` refuses an exchange account code that is too long or has a NUL byte, and a base currency that is not defined, by name. In PHP only the database can refuse them, and SQLite stores such a code. Test: `a_ledger_is_not_pointed_at_what_cannot_be`.
- Persian dates follow the calendar of ICU 76, like PHP built with it. ICU 77 and later place some leap years differently from about the year 1502 on.

## Without a counterpart

- Relations and queries of the PHP models. There are calls for the common ones (`journal()`, `transfers()`, `periods()`, `accounts()`, `currencies()`); the rest is SQL on the tables, which are part of what a version promises. That includes the stored totals of a closed period (`accounting_period_balances`).
- The callback of `revalue()` gets no connection: read the rates before the call.
- `Allocation::split()` of the PHP package keeps the keys of its array; `allocate()` returns the parts in the order of the weights.
- The artisan command `accounting:verify`: `examples/verify.rs` prints the same and has the same exit codes, but writes no log.

## tests/Unit/AllocationTest.php

| test | in | note |
| --- | --- | --- |
| parts_always_add_up_to_the_total | `tests/allocation.rs` |  |
| large_totals_do_not_overflow | `tests/allocation.rs` |  |
| each_part_is_within_one_of_its_exact_share_and_ties_go_to_earlier_keys | `tests/allocation.rs` |  |
| weights_must_be_usable | `tests/allocation.rs` | float and numeric-string weights cannot be written: a weight is an `i64` |

## tests/Unit/CalendarTest.php

| test | in | note |
| --- | --- | --- |
| monthly_keys_and_bounds | `tests/calendar.rs` |  |
| fiscal_year_starting_in_july | `tests/calendar.rs` |  |
| jalali_new_year | `tests/calendar.rs` |  |
| jalali_matches_the_reference_calendar | `tests/calendar.rs` |  |
| jalali_fiscal_year_starting_in_mehr | `tests/calendar.rs` |  |
| account_type_directions | `src/domain/account.rs` |  |
| periods_tile_time | `tests/calendar.rs` |  |
| fiscal_year_bounds_contain_their_periods | `tests/calendar.rs` |  |
| a_fiscal_year_name_round_trips_below_year_1000 | `tests/calendar.rs` |  |
| malformed_keys_and_years_are_refused | `tests/calendar.rs` |  |

## tests/Unit/PairerTest.php

| test | in | note |
| --- | --- | --- |
| a_one_to_many_entry_pairs_the_obvious_way | `src/domain/pairer.rs` |  |
| the_order_lines_are_written_in_does_not_matter | `src/domain/pairer.rs` |  |
| transfers_always_reproduce_the_lines | `src/domain/pairer.rs` |  |
| lines_it_cannot_store_are_refused | `src/domain/pairer.rs` |  |
| one_account_pairs_between_two_parties | `src/domain/pairer.rs` |  |
| lines_differing_only_in_kind_pair_the_same_whatever_their_order | `src/domain/pairer.rs` |  |
| a_null_and_an_empty_memo_pair_the_same_whatever_their_order | `src/domain/pairer.rs` |  |

## tests/Unit/SupportTest.php

| test | in | note |
| --- | --- | --- |
| a_certificate_checksum_cannot_collide_through_party_ids | `src/domain/period.rs` |  |
| integer_helpers_refuse_instead_of_overflowing | `src/domain/ints.rs` | `null` (a sum of no rows) is read by `Row::sum`, which gives 0 |
| isolation_levels_are_normalized_across_drivers | not ported | Laravel and MySQL only: it turns the level names of several PDO drivers into one form |

## tests/Feature/BoundariesTest.php

| test | in | note |
| --- | --- | --- |
| overdraft_by_exactly_one_unit_is_refused | `tests/boundaries.rs` |  |
| a_later_decrease_in_another_currency_does_not_block_a_withdrawal | `tests/boundaries.rs` |  |
| entries_on_the_first_day_after_a_hard_close_count_in_balances | `tests/reports.rs` |  |
| a_statement_includes_its_last_day | `tests/reports.rs` |  |
| a_close_waits_for_the_period_to_end | `tests/boundaries.rs` |  |
| a_soft_close_waits_for_the_period_to_end | `tests/boundaries.rs` |  |
| the_day_after_a_soft_close_takes_ordinary_entries | `tests/boundaries.rs` |  |
| an_adjusting_entry_never_enters_a_hard_closed_period | `tests/boundaries.rs` |  |
| reopening_a_period_leaves_earlier_soft_closes_alone | `tests/boundaries.rs` |  |
| a_raw_close_with_a_forged_certificate_is_refused | `tests/boundaries.rs` | PostgreSQL only, as in PHP; also shows that the true certificate passes |
| raw_entries_outside_their_period_are_refused | `tests/boundaries.rs` | PostgreSQL only, as in PHP. The books start a month earlier: in the PHP test, the guard of the books start refuses the day before the period |
| retrying_a_key_with_the_opposite_direction_is_a_conflict | `tests/boundaries.rs` |  |
| retrying_a_key_for_another_party_is_a_conflict | `tests/boundaries.rs` |  |
| retrying_a_key_with_another_base_amount_is_a_conflict | `tests/boundaries.rs` |  |
| the_checker_finds_each_planted_breach | `tests/reports.rs` | SQLite only, as in PHP |
| the_checker_finds_a_balance_one_unit_below_zero | `tests/reports.rs` | SQLite only, as in PHP |
| the_checker_finds_a_tampered_closed_period | `tests/reports.rs` | SQLite only, as in PHP |
| the_checker_finds_a_contra_balance_below_zero | `tests/reports.rs` | SQLite only, as in PHP |
| an_account_does_not_go_both_up_and_down_in_one_entry | `tests/boundaries.rs` |  |
| the_first_day_after_a_hard_close_takes_entries_and_the_last_day_before_does_not | `tests/boundaries.rs` |  |
| a_period_closes_on_the_day_after_it_ends | `tests/boundaries.rs` |  |
| periods_soft_close_in_order_and_record_their_reopening | `tests/boundaries.rs` |  |
| a_missing_period_behind_a_hard_close_does_not_reopen | `tests/boundaries.rs` |  |
| a_year_with_only_expenses_is_closed_before_its_last_period | `tests/boundaries.rs` |  |
| an_unchanged_rerun_after_ten_runs_returns_the_tenth | `tests/boundaries.rs` |  |
| the_checker_finds_each_breach_at_its_edge | `tests/reports.rs` | SQLite only, as in PHP |

## tests/Feature/CurrencyTest.php

| test | in | note |
| --- | --- | --- |
| a_definition_is_idempotent_and_never_changes | `tests/currency.rs` |  |
| an_unused_currency_can_be_deleted_and_a_used_one_cannot | `tests/currency.rs` |  |
| codes_and_decimals_are_checked | `tests/currency.rs` | negative decimals cannot be written: they are a `u8` |
| a_definition_that_rolls_back_is_forgotten | `tests/currency.rs` | the crate keeps no currency in memory; the test pins it |
| a_currency_name_longer_than_its_column_is_refused | `tests/currency.rs` |  |
| a_draft_refuses_a_currency_code_that_is_not_upper_case | `tests/currency.rs` |  |

## tests/Feature/FiscalYearTest.php

| test | in | note |
| --- | --- | --- |
| a_july_year_closes_on_june_30_and_its_last_period_after_that | `tests/fiscal_year.rs` |  |

## tests/Feature/IdempotencyTest.php

| test | in | note |
| --- | --- | --- |
| a_retry_returns_the_entry_already_written | `tests/idempotency.rs` |  |
| reworded_text_reordered_lines_or_another_day_is_still_a_retry | `tests/idempotency.rs` |  |
| same_key_with_different_lines_is_refused | `tests/idempotency.rs` |  |
| an_explicit_base_amount_equal_to_the_amount_is_the_same_line | `tests/idempotency.rs` |  |
| one_document_can_have_several_purposes | `tests/idempotency.rs` |  |
| an_unsaved_source_is_refused | `tests/idempotency.rs` | there is no unsaved model; a reference with an empty id is refused in its place |
| a_fresh_post_says_it_was_just_written | `tests/idempotency.rs` |  |
| a_retry_as_an_adjusting_entry_is_a_conflict | `tests/idempotency.rs` |  |
| package_source_types_are_reserved | `tests/idempotency.rs` |  |
| keys_are_checked_against_their_columns | `tests/idempotency.rs` |  |
| a_field_cannot_imitate_another_line_in_the_fingerprint | `src/domain/draft.rs` |  |
| an_actor_must_be_saved | `tests/idempotency.rs` | there is no unsaved model; a reference with an empty id is refused in its place |
| a_retry_by_another_actor_is_a_retry_and_keeps_the_first_actor | `tests/idempotency.rs` |  |
| text_that_is_not_utf8_is_refused_before_fingerprinting | not ported | a Rust string is always valid UTF-8 |
| ledger_chart_and_currency_text_that_is_not_utf8_is_refused | not ported | a Rust string is always valid UTF-8 |
| a_system_entry_replayed_with_another_kind_is_a_conflict | `src/internal_tests.rs` |  |
| application_code_cannot_post_a_system_entry | not ported | `post_system` is private to the crate: a call from outside does not compile |
| an_account_model_of_another_ledger_is_refused | `tests/idempotency.rs` |  |

## tests/Feature/ImmutabilityTest.php

| test | in | note |
| --- | --- | --- |
| entries_and_transfers_cannot_change | not ported | no call changes or deletes a stored entry or transfer, and `Entry` and `Transfer` are plain values. Around the crate: `entries_and_transfers_are_append_only` in `tests/postgres_guards.rs` |
| journal_rows_are_never_created_through_eloquent | not ported | no public call takes a row to insert: entries, transfers and certificates are only written by posting and closing |
| a_currency_created_through_eloquent_is_checked_like_a_defined_one | `tests/immutability.rs` | through `define_currency()`, the only way to create one; negative and non-numeric decimals cannot be written (`u8`) |
| an_account_type_never_changes | not ported | `AccountChange` cannot change a type. Around the crate: `identities_are_frozen` in `tests/postgres_guards.rs` |
| posting_rules_of_a_used_account_are_fixed | `tests/immutability.rs` |  |
| identity_and_rule_changes_lock_their_row_until_they_commit | `tests/immutability.rs` | PostgreSQL only: SQLite has no row locks, and its write transactions start with BEGIN IMMEDIATE |
| an_account_can_be_renamed | `tests/immutability.rs` |  |
| a_rollback_outside_tests_does_not_erase_the_books | not ported | Laravel only: the crate has no call that drops its tables |

## tests/Feature/InputTest.php

| test | in | note |
| --- | --- | --- |
| a_nul_byte_is_refused_wherever_text_is_stored_or_looked_up | `tests/input.rs` |  |
| an_amount_that_is_not_an_int_is_refused_not_cast | not ported | an amount is an `i64`: a float, a string, a bool or a missing one does not compile |
| a_party_loaded_without_its_key_is_refused | `tests/input.rs` | a reference with an empty id stands for the record without its key |
| malformed_keys_and_chart_rows_are_named_not_raw_errors | `tests/input.rs` | a chart row without a code, name or type and bool decimals do not compile |
| every_index_name_fits_mysql | `tests/input.rs` | SQLite only, as in PHP; 63 bytes is also the limit of PostgreSQL |

## tests/Feature/InvariantsTest.php

| test | in | note |
| --- | --- | --- |
| a_healthy_ledger_passes_every_check | `tests/invariants.rs` |  |
| a_raw_write_that_bypasses_the_app_is_caught | `tests/invariants.rs` |  |
| one_account_between_two_party_types_is_not_malformed | `tests/invariants.rs` |  |
| raw_rows_a_constraint_would_refuse_are_reported_on_sqlite | `tests/invariants.rs` | SQLite only, as in PHP |
| a_reversal_that_is_not_an_exact_mirror_is_reported | `tests/invariants.rs` | SQLite only, as in PHP |
| a_period_key_the_calendar_rejects_is_a_breach_not_a_crash | `tests/invariants.rs` |  |
| a_check_that_cannot_load_does_not_hide_the_others | `tests/invariants.rs` | a check is a value, not a class name, so the test uses one whose `check` fails |
| the_worst_finding_decides_the_exit_code | `tests/invariants.rs` |  |
| verifying_an_unknown_ledger_fails | `tests/invariants.rs` | through `verify()` and its exit code; there is no command |
| a_non_ascii_entry_series_is_gapless | `tests/invariants.rs` |  |
| a_mirrored_reversal_of_another_ledgers_entry_is_reported | `tests/invariants.rs` | SQLite only, as in PHP |
| entry_numbers_are_checked_as_the_range_1_to_n | `tests/invariants.rs` | SQLite only, as in PHP |
| a_non_digit_number_suffix_cannot_hide_a_gap | `tests/invariants.rs` | SQLite only, as in PHP |
| an_entry_without_a_number_in_a_numbered_year_is_a_breach | `tests/invariants.rs` |  |
| row_rules_sqlite_has_no_check_for_are_reported | `tests/invariants.rs` | SQLite only, as in PHP |
| rows_stay_in_their_ledger_on_every_driver | `tests/invariants.rs` |  |
| a_stored_fiscal_year_the_calendar_disagrees_with_is_a_breach | `tests/invariants.rs` |  |
| numbers_in_a_non_canonical_form_cannot_hide_a_gap | `tests/invariants.rs` | SQLite only, as in PHP |
| a_capped_breach_list_says_it_was_capped | `tests/invariants.rs` | SQLite only, as in PHP |
| verify_fails_when_there_was_nothing_to_check | `tests/invariants.rs` |  |
| the_built_in_checks_run_whatever_the_config_lists | `tests/invariants.rs` |  |
| a_hard_closed_period_set_back_to_open_is_reported | `tests/invariants.rs` | SQLite only, as in PHP |
| an_entry_before_the_books_start_and_a_reversed_year_end_close_are_reported | `tests/invariants.rs` | SQLite only, as in PHP |
| a_balance_close_to_the_64_bit_limit_is_reported_before_it_is_unreadable | `tests/invariants.rs` |  |

## tests/Feature/JalaliFiscalYearTest.php

| test | in | note |
| --- | --- | --- |
| a_mehr_year_closes_on_the_last_day_of_shahrivar | `tests/jalali_fiscal_year.rs` | the fiscal year of 1405-06 is read from its period |

## tests/Feature/MultiCurrencyTest.php

| test | in | note |
| --- | --- | --- |
| a_single_currency_entry_needs_no_exchange_rows | `tests/multi_currency.rs` |  |
| an_exchange_goes_through_the_exchange_account | `tests/multi_currency.rs` |  |
| revaluation_and_a_later_sale_book_the_exchange_result | `tests/multi_currency.rs` |  |
| revaluation_works_per_party | `tests/multi_currency.rs` |  |
| conversion_rounding_of_one_per_line_lands_on_the_exchange_account | `tests/multi_currency.rs` |  |
| typos_are_refused_not_booked_as_exchange_results | `tests/multi_currency.rs` |  |
| a_realized_difference_at_settlement_is_explicit | `tests/multi_currency.rs` |  |
| account_and_currency_rules | `tests/multi_currency.rs` |  |
| a_revaluable_exchange_account_is_refused | `tests/multi_currency.rs` |  |
| a_reversed_revaluation_can_be_redone_at_another_rate | `tests/multi_currency.rs` |  |
| the_year_end_close_moves_value_and_leaves_foreign_units | `tests/multi_currency.rs` |  |
| the_exchange_account_code_matches_byte_for_byte | `tests/multi_currency.rs` |  |
| mixed_currencies_need_an_exchange_account | `tests/multi_currency.rs` |  |
| a_reversal_of_an_exchange_mirrors_both_amounts | `tests/multi_currency.rs` |  |
| closed_periods_roll_forward_foreign_and_party_balances | `tests/multi_currency.rs` |  |
| a_revaluation_cannot_be_backdated_before_a_later_one | `tests/multi_currency.rs` |  |
| sums_past_64_bits_are_refused_not_crashed | `tests/multi_currency.rs` |  |
| revaluation_uses_a_usable_exchange_account | `tests/multi_currency.rs` |  |
| revaluation_dates_are_capped_like_postings | `tests/multi_currency.rs` |  |
| a_reversed_revaluation_no_longer_blocks_earlier_dates | `tests/multi_currency.rs` |  |
| base_reads_do_not_add_up_units_of_different_currencies | `tests/multi_currency.rs` |  |
| revaluation_totals_past_64_bits_are_refused | `tests/multi_currency.rs` |  |
| an_exchange_result_the_lines_do_not_carry_is_refused | `tests/multi_currency.rs` |  |
| a_result_in_a_currency_that_does_not_move_says_so | `tests/multi_currency.rs` |  |
| a_redo_after_reversing_a_revaluation_in_a_soft_closed_month | `tests/multi_currency.rs` |  |
| an_earlier_revaluation_is_not_reversed_under_a_later_one | `tests/multi_currency.rs` |  |
| the_line_cap_applies_to_each_line_not_each_transfer | `tests/multi_currency.rs` |  |
| retrying_a_revaluation_reversal_under_a_later_run_returns_the_reversal | `tests/multi_currency.rs` |  |
| a_declared_exchange_result_must_equal_the_gap_its_lines_carry | `tests/multi_currency.rs` |  |
| the_exchange_account_is_a_revenue_or_expense_account | `tests/multi_currency.rs` |  |
| an_exchange_result_in_the_base_currency_is_refused | `tests/multi_currency.rs` |  |
| a_direct_row_on_the_exchange_account_is_reported | `tests/multi_currency.rs` |  |
| a_revaluation_is_not_dated_before_a_later_reversal_of_an_earlier_one | `tests/multi_currency.rs` |  |
| a_declared_result_in_an_exchanged_currency_is_carried_exactly | `tests/multi_currency.rs` |  |
| a_holding_sold_at_its_current_value_instead_of_its_carrying_value_is_reported | `tests/multi_currency.rs` |  |
| a_later_revaluation_reversed_on_a_later_date_still_blocks_an_earlier_run | `tests/multi_currency.rs` |  |
| an_earlier_revaluation_is_not_reversed_into_the_days_a_reversed_later_one_stood | `tests/multi_currency.rs` |  |
| a_revaluation_is_not_dated_after_today | `tests/multi_currency.rs` |  |
| a_revaluation_target_keeps_the_sign_of_its_units | `tests/multi_currency.rs` |  |
| the_rounding_tolerance_stops_at_one_per_converting_line | `tests/multi_currency.rs` |  |
| an_exchange_result_takes_a_positive_amount_and_says_which_call_to_use | `tests/multi_currency.rs` |  |
| balances_lists_every_currency_an_account_holds | `tests/reports.rs` |  |
| balances_reads_every_currency_of_one_party_as_of_a_date | `tests/reports.rs` |  |
| a_statement_reads_a_fixed_currency_account_in_its_own_units | `tests/reports.rs` |  |

## tests/Feature/PeriodCloseTest.php

| test | in | note |
| --- | --- | --- |
| a_hard_close_certifies_the_period | `tests/period_close.rs` |  |
| closing_twice_is_a_no_op | `tests/period_close.rs` |  |
| nothing_posts_into_or_behind_a_closed_period | `tests/period_close.rs` |  |
| close_readiness | `tests/period_close.rs` |  |
| balances_roll_forward_from_closed_periods_exactly | `tests/reports.rs` |  |
| roll_forward_is_skipped_over_an_out_of_order_close | `tests/reports.rs` |  |
| a_statement_shows_one_line_per_entry_with_the_other_side | `tests/reports.rs` |  |
| a_closed_period_model_is_final | not ported | A `Period` is a value that nothing writes back; there is no model to update or delete. The PostgreSQL guards cover raw writes |
| a_period_model_loaded_before_a_close_cannot_undo_it | not ported | A `Period` is a value that nothing writes back; there is no model to update or delete. The PostgreSQL guards cover raw writes |
| a_period_keeps_its_identity_and_bounds | not ported | A `Period` is a value that nothing writes back; there is no model to update or delete. The PostgreSQL guards cover raw writes |
| no_entry_is_dated_before_the_books_start | `tests/period_close.rs` |  |
| a_month_nobody_posted_in_still_closes_in_order | `tests/period_close.rs` |  |
| prepared_periods_skip_closed_history_and_refuse_a_reversed_range | `tests/period_close.rs` |  |
| a_day_before_the_books_start_is_not_open | `src/internal_tests.rs` |  |
| only_an_open_period_can_be_deleted | not ported | A `Period` is a value that nothing writes back; there is no model to update or delete. The PostgreSQL guards cover raw writes |
| a_reopened_period_keeps_its_close_record_and_cannot_be_deleted | `tests/period_close.rs` | A `Period` has no delete; that a raw one is refused is asserted on PostgreSQL |
| a_long_statement_pages_by_key_and_can_be_read_twice | `tests/reports.rs` |  |
| balances_inside_a_closed_period_and_after_an_out_of_order_close | `tests/reports.rs` |  |
| periods_before_the_books_start_are_not_closed | `tests/period_close.rs` |  |
| a_soft_close_of_a_hard_closed_period_is_refused | `tests/period_close.rs` |  |
| a_statement_reads_its_opening_when_enumerated | `tests/reports.rs` |  |
| a_statement_from_the_first_possible_day | `tests/reports.rs` |  |
| a_statement_balance_past_64_bits_overflows_cleanly | `tests/reports.rs` |  |
| a_party_statement_rolls_forward_that_party_only | `tests/reports.rs` |  |
| reads_refuse_an_unsaved_party_and_an_unknown_currency | `tests/reports.rs` | there is no unsaved model; a reference with an empty id is refused in its place |
| a_reopen_before_the_books_start_is_refused_and_leaves_no_row | `tests/period_close.rs` |  |
| rows_left_before_a_moved_start_do_not_block_closes | `tests/period_close.rs` | Starts the books earlier than PHP does, so that rows before the moved start exist |
| a_swapped_date_range_is_refused_not_read_as_empty | `tests/reports.rs` |  |
| a_statement_credit_of_exactly_2_pow_63_overflows_cleanly | `tests/reports.rs` |  |
| a_close_committed_while_a_balance_is_read_is_not_lost | `tests/reports.rs` | PostgreSQL only: a second connection closes the period while a lock holds the reader between its two reads |
| a_reopen_behind_a_hard_close_leaves_no_row | `tests/period_close.rs` |  |
| reopening_an_idle_month_reopens_the_later_soft_closes | `tests/period_close.rs` |  |
| no_period_past_a_year_end_closes_before_that_year_is_closed | `tests/period_close.rs` |  |
| a_detailed_statement_reads_counter_accounts_from_the_whole_entry | `tests/reports.rs` |  |
| recorded_times_are_utc_instants_whatever_the_app_timezone | `tests/period_close.rs` | The timezone changed is that of the PostgreSQL session; the crate reads no other |
| a_close_refused_for_an_earlier_month_writes_no_rows | `tests/period_close.rs` |  |
| period_helpers_take_y_m_d_strings | `tests/period_close.rs` | With `Date` values; text is not taken |

## tests/Feature/PostgresGuardsTest.php

| test | in | note |
| --- | --- | --- |
| entries_and_transfers_are_append_only | `tests/postgres_guards.rs` | PostgreSQL only |
| every_row_is_balanced_by_construction | `tests/postgres_guards.rs` | PostgreSQL only |
| an_entry_missing_a_transfer_fails_at_commit | `tests/postgres_guards.rs` | PostgreSQL only |
| a_complete_raw_entry_is_accepted | `tests/postgres_guards.rs` |  |
| transfers_cannot_be_added_to_a_committed_entry | `tests/postgres_guards.rs` | PostgreSQL only |
| rows_stay_in_their_ledger_and_on_their_entry_date | `tests/postgres_guards.rs` |  |
| account_rules_are_enforced_on_raw_transfers | `tests/postgres_guards.rs` | PostgreSQL only |
| an_exact_type_overload_does_not_replace_a_guard_helper | `tests/postgres_guards.rs` | PostgreSQL only |
| the_side_guard_finds_its_account_by_index | `tests/postgres_guards.rs` | PostgreSQL only |
| a_reversal_of_a_reversal_is_impossible | `tests/postgres_guards.rs` |  |
| nothing_is_written_behind_a_close | `tests/postgres_guards.rs` | PostgreSQL only |
| a_closed_period_never_reopens | `tests/postgres_guards.rs` | PostgreSQL only |
| an_open_period_with_a_close_record_cannot_be_deleted | `tests/postgres_guards.rs` | PostgreSQL only |
| a_closed_period_certificate_cannot_be_forged | `tests/postgres_guards.rs` | PostgreSQL only |
| a_stale_snapshot_cannot_overdraw_a_wallet | `tests/postgres_guards.rs` | PostgreSQL only |
| identities_are_frozen | `tests/postgres_guards.rs` | PostgreSQL only |
| purge_erases_a_whole_ledger_and_nothing_else | `tests/postgres_guards.rs` | the purge flag is PostgreSQL only |
| an_open_posting_holds_the_ledger_lock_until_it_commits | `tests/postgres_guards.rs` | PostgreSQL only |
| a_running_close_blocks_a_raw_backdated_insert | `tests/postgres_guards.rs` | PostgreSQL only |
| withdrawals_from_one_wallet_wait_for_each_other_but_not_for_other_wallets | `tests/postgres_guards.rs` | PostgreSQL only |
| an_open_posting_blocks_the_real_close | `tests/postgres_guards.rs` | PostgreSQL only |
| an_idempotent_close_does_not_wait_for_postings | `tests/postgres_guards.rs` | PostgreSQL only |
| a_running_close_blocks_a_real_posting | `tests/postgres_guards.rs` | PostgreSQL only |
| two_workers_posting_the_same_key_converge_on_one_entry | `tests/postgres_guards.rs` | PostgreSQL only |
| a_reversal_racing_another_reversal_is_refused_cleanly | `tests/postgres_guards.rs` | PostgreSQL only |
| first_postings_of_a_year_with_different_settings_wait_for_each_other | `tests/postgres_guards.rs` | PostgreSQL only |
| postings_of_one_year_wait_for_each_other_only_when_numbered | `tests/postgres_guards.rs` | PostgreSQL only |
| a_first_posting_that_commits_midway_still_numbers_the_next_one | `tests/postgres_guards.rs` | PostgreSQL only |
| a_reversal_holds_the_ledger_before_it_chooses_its_date | `tests/postgres_guards.rs` | PostgreSQL only |
| a_year_end_close_holds_its_retained_earnings_account | `tests/postgres_guards.rs` | PostgreSQL only |
| a_serialization_failure_is_retried_by_the_documented_loop | `tests/postgres_guards.rs` | PostgreSQL only; the loop of README.md |
| adding_a_child_account_does_not_scan_every_ledgers_accounts | `tests/postgres_guards.rs` | PostgreSQL only |
| the_documented_application_role_can_run_the_books | `tests/postgres_guards.rs` | PostgreSQL only; the grants of SECURITY.md |
| the_row_constraints_hold_without_the_package | `tests/postgres_guards.rs` | SQLite has the unique keys only; the checks and triggers are tested on PostgreSQL |
| truncate_is_refused | `tests/postgres_guards.rs` | PostgreSQL only |
| a_raw_close_needs_exactly_the_certificate_rows_of_its_period | `tests/postgres_guards.rs` | PostgreSQL only |
| a_stray_certificate_row_does_not_block_the_close | `tests/postgres_guards.rs` |  |
| an_entry_cannot_reverse_another_ledgers_entry | `tests/postgres_guards.rs` |  |
| period_rows_tile_time | `tests/postgres_guards.rs` | PostgreSQL only |
| a_purge_refuses_new_rows_in_its_ledger | `tests/postgres_guards.rs` | PostgreSQL only |
| counters_currencies_and_certificates_stay_sane | `tests/postgres_guards.rs` | the currency part on both, the rest needs a trigger |
| a_close_runs_under_read_committed_only | `tests/postgres_guards.rs` | PostgreSQL only |
| a_posting_whose_period_closed_after_its_snapshot_fails_to_serialize | `tests/postgres_guards.rs` | PostgreSQL only |
| a_raw_close_waits_for_an_open_posting | `tests/postgres_guards.rs` | PostgreSQL only |
| a_posting_share_locks_the_accounts_it_reads_rules_from | `tests/postgres_guards.rs` | PostgreSQL only |
| reparenting_share_locks_the_ancestors | `tests/postgres_guards.rs` | PostgreSQL only |
| the_first_balance_lock_of_a_wallet_serializes_under_repeatable_read | `tests/postgres_guards.rs` | PostgreSQL only |
| a_revaluation_writes_a_new_version_of_the_ledger_row | `tests/postgres_guards.rs` | PostgreSQL only |
| a_counter_committed_after_the_snapshot_is_never_number_zero | `tests/postgres_guards.rs` | PostgreSQL only |
| a_hold_outcome_locks_the_placement | `tests/postgres_guards.rs` | PostgreSQL only |
| a_period_keeps_its_bounds_and_never_reopens_behind_a_close | `tests/postgres_guards.rs` | PostgreSQL only |
| a_reversal_row_must_name_what_it_reverses_is_not_a_reversal | `tests/postgres_guards.rs` | PostgreSQL only |
| a_purge_after_a_posting_in_one_transaction_commits | `tests/postgres_guards.rs` |  |
| counters_only_move_forward | `tests/postgres_guards.rs` | PostgreSQL only |
| a_transfer_seq_outside_its_entry_is_refused | `tests/postgres_guards.rs` | PostgreSQL only |
| racing_overlapping_periods_cannot_both_commit | `tests/postgres_guards.rs` | PostgreSQL only |
| hold_outcomes_need_read_committed | `tests/postgres_guards.rs` | PostgreSQL only |
| a_reversal_racing_one_with_another_date_is_refused | `tests/postgres_guards.rs` | PostgreSQL only |
| a_revaluation_committed_while_a_reversal_waits_blocks_it | `tests/postgres_guards.rs` | PostgreSQL only |
| a_posting_share_locks_the_exchange_account_it_checks | `tests/postgres_guards.rs` | PostgreSQL only |
| the_purge_flag_erases_whole_ledgers_only | `tests/postgres_guards.rs` | PostgreSQL only |
| clearing_the_purge_flag_before_commit_does_not_free_a_certificate_row | `tests/postgres_guards.rs` | PostgreSQL only |
| close_and_reopen_records_are_written_by_their_transitions_only | `tests/postgres_guards.rs` | PostgreSQL only |
| a_raw_transition_is_not_credited_to_the_previous_actor | `tests/postgres_guards.rs` | PostgreSQL only |
| accounts_are_never_deleted_and_a_moved_subtree_counts_toward_the_depth_limit | `tests/postgres_guards.rs` | PostgreSQL only |
| a_purge_waits_for_an_open_posting_and_erases_it_too | `tests/postgres_guards.rs` | PostgreSQL only |
| certificate_writes_wait_for_a_close_in_flight | `tests/postgres_guards.rs` | PostgreSQL only |
| a_raw_soft_close_waits_for_an_open_posting | `tests/postgres_guards.rs` | PostgreSQL only |
| a_raw_reopen_waits_for_a_close_in_flight | `tests/postgres_guards.rs` | PostgreSQL only |
| guard_functions_ignore_tables_that_shadow_theirs | `tests/postgres_guards.rs` | PostgreSQL only |
| the_migrations_roll_back_and_apply_again | `tests/postgres_guards.rs` | PostgreSQL only; the crate has no call that drops the schema, so what rolls back is the transaction that installed it |
| a_repeatable_read_posting_behind_a_later_hard_close_fails_to_serialize | `tests/postgres_guards.rs` | PostgreSQL only |
| a_repeatable_read_posting_behind_a_later_raw_soft_close_fails_to_serialize | `tests/postgres_guards.rs` | PostgreSQL only |
| account_rules_and_ledger_identity_change_under_read_committed_only | `tests/postgres_guards.rs` | PostgreSQL only |
| a_period_is_created_under_read_committed_only | `tests/postgres_guards.rs` | PostgreSQL only |
| an_entry_records_the_time_it_was_written_not_its_transaction_start | `tests/postgres_guards.rs` | PostgreSQL only |
| recorded_times_keep_microseconds_so_later_numbers_get_later_times | `tests/postgres_guards.rs` | PostgreSQL only |
| every_guard_function_pins_its_search_path | `tests/postgres_guards.rs` | PostgreSQL only |
| ledger_settings_are_guarded_by_the_database_too | `tests/postgres_guards.rs` | PostgreSQL only |
| never_negative_turns_on_after_use_but_not_off | `tests/postgres_guards.rs` | PostgreSQL only |
| preparing_periods_waits_for_the_ledger_before_the_period_lock | `tests/postgres_guards.rs` | PostgreSQL only |
| verify_finds_breaches_planted_past_the_triggers | `tests/postgres_guards.rs` | PostgreSQL only |

## tests/Feature/PostingTest.php

| test | in | note |
| --- | --- | --- |
| a_sale_with_tax_is_stored_as_balanced_transfers | `tests/posting.rs` |  |
| a_group_account_balance_is_refused_not_a_silent_zero | `tests/reports.rs` |  |
| preview_shows_debits_and_credits_without_writing | `tests/posting.rs` |  |
| an_unbalanced_entry_is_refused_with_its_journal | `tests/posting.rs` |  |
| a_full_swap_is_caught_when_one_side_is_wrong | `tests/posting.rs` |  |
| a_single_line_entry_is_refused | `tests/posting.rs` |  |
| unknown_and_group_accounts_are_refused | `tests/posting.rs` |  |
| party_rules | `tests/posting.rs` |  |
| an_account_cannot_go_up_and_down_in_one_entry | `tests/posting.rs` |  |
| an_archived_account_is_refused | `tests/posting.rs` |  |
| guards_on_amounts_and_dates | `tests/posting.rs` |  |
| sqlite_posts_only_with_foreign_keys_enforced | `tests/posting.rs` | SQLite only, as in PHP |
| a_party_type_with_a_colon_is_refused | `tests/posting.rs` |  |
| amounts_are_positive | `tests/posting.rs` |  |
| a_failed_post_leaves_nothing_behind | `tests/posting.rs` |  |
| ledgers_are_isolated | `tests/posting.rs` |  |
| a_ledger_with_entries_keeps_its_identity | `tests/posting.rs` |  |
| account_parent_rules | `tests/posting.rs` |  |
| a_contra_account_increases_on_the_opposite_side | `tests/posting.rs` |  |
| prepare_periods_creates_rows_ahead | `tests/posting.rs` |  |
| balance_dates_must_be_strict | not ported | a date is a `Date`, not a text |
| entry_rows_are_written_once | `tests/posting.rs` |  |
| a_parent_with_children_stays_a_group | `tests/posting.rs` |  |
| only_assets_and_liabilities_are_revaluable | `tests/posting.rs` |  |
| a_ledger_needs_a_saved_owner_and_a_real_start_date | `tests/posting.rs` | a day that does not exist and a time with an offset are not a `Date`; an owner with an empty id and a date before year 1 are refused |
| an_unknown_currency_is_refused_on_read | `tests/posting.rs` |  |
| year_zero_is_not_a_date | `tests/posting.rs` |  |
| preview_refuses_what_post_refuses_in_the_draft | `tests/posting.rs` |  |
| setup_arguments_are_refused_as_invalid_arguments | `tests/posting.rs` | an unknown type or party rule does not compile; a ledger always comes from the database, and one that is gone is refused in `a_ledger_purged_already_is_refused` |
| a_deep_chart_is_not_reported_as_a_cycle | `tests/posting.rs` |  |
| a_purge_erases_every_kind_of_row_and_a_recreated_ledger_starts_clean | `tests/posting.rs` |  |
| a_ledger_purged_already_is_refused | `tests/posting.rs` | a purge does not change the `Ledger` the caller holds, so there is one case, not two |
| an_unknown_fixed_currency_in_a_chart_is_an_invalid_entry | `tests/posting.rs` |  |
| meta_that_cannot_be_stored_as_json_is_refused_by_the_draft | not ported | a `serde_json::Value` holds neither invalid UTF-8 nor NAN |
| an_account_is_never_deleted | not ported | there is no function that deletes an account |
| a_moved_subtree_counts_toward_the_depth_limit | `tests/posting.rs` |  |
| migrations_refuse_a_table_prefix | not ported | Laravel only: there is no table prefix |
| each_ledger_keeps_the_settings_it_was_created_with | `tests/posting.rs` |  |
| a_ledgers_settings_change_only_until_they_are_used | `tests/posting.rs` |  |
| the_exchange_account_cannot_be_frozen_one_way | `tests/posting.rs` |  |
| seed_chart_refuses_a_typo_and_an_account_whose_rules_differ | `tests/posting.rs` | an unknown key and a flag given as text do not compile |
| ids_are_lower_case_and_dates_serialize_as_accounting_dates | `tests/posting.rs` |  |
| a_partly_published_config_keeps_the_defaults_it_leaves_out | `tests/posting.rs` | through `config_mut()`: there is no config file |
| the_facade_can_be_faked_in_application_tests | not ported | Laravel only: there is no facade |

## tests/Feature/ReversalTest.php

| test | in | note |
| --- | --- | --- |
| a_reversal_mirrors_every_transfer_in_the_open_period | `tests/reversal.rs` |  |
| reversing_twice_returns_the_same_reversal | `tests/reversal.rs` |  |
| a_reversal_cannot_be_reversed | `tests/reversal.rs` |  |
| a_reversal_needs_a_reason | `tests/reversal.rs` |  |
| an_archived_account_can_still_be_reversed | `tests/reversal.rs` |  |
| a_reversal_of_a_closed_period_is_dated_today | `tests/reversal.rs` |  |
| today_is_the_ledgers_day_not_utc | `tests/reversal.rs` |  |
| reversal_works_with_an_enforced_morph_map | `tests/reversal.rs` | There is no morph map; the stored source type is asserted |
| an_explicit_reversal_date_is_checked_like_a_posting_date | `tests/reversal.rs` | A `Date` cannot hold the two malformed dates; a date before year 1 is tested as well |
| a_reason_too_long_for_the_description_is_refused | `tests/reversal.rs` |  |
| a_lowered_line_cap_does_not_block_a_reversal | `tests/reversal.rs` |  |
| a_second_reversal_with_another_date_is_refused | `tests/reversal.rs` |  |
| an_unsaved_entry_is_refused_as_an_invalid_argument | not ported | An `Entry` only comes from the database, so there is no unsaved one |
| an_actor_too_long_for_its_columns_is_refused_before_writing | `tests/reversal.rs` |  |
| a_reversal_mirrors_the_stored_entry_not_the_relation_the_caller_loaded | `tests/reversal.rs` | An `Entry` holds no transfers; a copy with changed fields is passed |
| a_reversal_is_never_dated_before_its_original | `tests/reversal.rs` |  |
| a_raw_reversal_dated_before_its_original_is_reported | `tests/reversal.rs` | SQLite only, as in PHP: PostgreSQL refuses the raw writes |
| a_reason_that_is_not_utf8_is_an_invalid_argument | not ported | A Rust string is always UTF-8 |
| an_entry_of_another_ledger_is_not_reversed_through_this_one | `tests/reversal.rs` |  |
| the_database_refuses_a_reversal_of_another_ledgers_entry | `tests/reversal.rs` |  |

## tests/Feature/RobustnessTest.php

| test | in | note |
| --- | --- | --- |
| a_hold_ends_though_its_accounts_were_archived_or_its_value_passed_the_cap | `tests/robustness.rs` |  |
| a_settlement_keeps_the_checks_on_what_the_caller_chose | `tests/robustness.rs` |  |
| reopening_a_period_that_was_never_closed_writes_nothing | `tests/robustness.rs` |  |
| every_run_of_a_year_closes_into_one_account_even_after_one_that_nets_to_zero | `tests/robustness.rs` |  |
| retained_earnings_must_be_able_to_take_a_loss | `tests/robustness.rs` |  |
| an_unchanged_rerun_returns_the_latest_run_whatever_the_writers_clock | `tests/robustness.rs` | SQLite only, as in PHP |
| balances_work_with_lazy_loading_prevented | not ported | Eloquent only: nothing is loaded lazily |
| retries_and_reversals_do_not_read_a_lagging_replica | not ported | Laravel only: every statement runs on the one connection the caller gives |
| a_currency_known_in_one_database_is_looked_up_again_in_another | `tests/robustness.rs` |  |
| a_purge_that_rolls_back_leaves_the_model_saved | `tests/robustness.rs` |  |
| every_operation_on_a_purged_ledger_names_the_reason | `tests/robustness.rs` |  |
| an_unknown_account_is_an_invalid_entry_wherever_it_is_named | `tests/robustness.rs` |  |
| verify_is_not_ok_when_it_checked_nothing | `tests/reports.rs` |  |
| verify_reads_the_ledgers_current_settings | `tests/reports.rs` | `verify()` takes ids, so it cannot be handed a stale ledger |
| a_verify_command_that_cannot_read_exits_unchecked | `tests/reports.rs` | on `examples/verify.rs`, the counterpart of the command |
| verify_sees_what_only_postgresql_constrains | `tests/reports.rs` | SQLite only, as in PHP |
| a_document_counter_is_not_read_as_a_gap_once_its_series_numbers_the_journal | `tests/reports.rs` |  |
| an_error_message_shows_the_start_of_a_large_draft | `tests/robustness.rs` |  |
| a_date_before_the_persian_calendar_is_named_as_the_reason | `tests/robustness.rs` | the day in the text differs, see above |
| a_chart_larger_than_the_parameter_limit_closes_reports_and_purges | `tests/robustness.rs` | PostgreSQL only, as in PHP; takes about 35 seconds |
| the_year_end_account_cannot_become_never_negative | `tests/robustness.rs` |  |
| recorded_times_serialize_as_the_same_instant_in_any_timezone | `tests/robustness.rs` | on PostgreSQL with the session in another timezone |
| revaluing_a_ledger_without_foreign_balances_needs_no_exchange_account | `tests/robustness.rs` |  |
| a_deleted_partys_balance_can_still_be_read | `tests/reports.rs` | a party is a type and an id, so the test uses one that no table knows |
| periods_are_prepared_and_years_closed_within_bounds | `tests/robustness.rs` |  |
| an_income_statement_is_not_emptied_by_a_close_that_commits_while_it_reads | `tests/robustness.rs` | PostgreSQL only: a second connection closes the year right after the first read of the entries |
| a_failing_check_keeps_what_it_found | `tests/reports.rs` |  |
| tampering_shows_next_to_a_period_of_unknown_status | `tests/reports.rs` | SQLite only, as in PHP |
| a_currency_deleted_after_it_was_read_is_unknown | `tests/robustness.rs` |  |
| publishing_the_migrations_again_adds_only_new_ones | not ported | Laravel only: there are no migration files. `tests/schema.rs` shows that `install()` can run again |

## tests/Feature/SequenceTest.php

| test | in | note |
| --- | --- | --- |
| entries_are_not_numbered_by_default | `tests/sequence.rs` | The case of a published config without the key cannot exist |
| entry_numbers_restart_each_fiscal_year | `tests/sequence.rs` |  |
| numbers_need_a_transaction | `tests/sequence.rs` |  |
| a_rolled_back_number_is_reused | `tests/sequence.rs` |  |
| gapless_check_handles_like_wildcards_in_the_series | `tests/sequence.rs` |  |
| the_entry_series_is_not_for_documents | `tests/sequence.rs` |  |
| the_allocator_refuses_the_entry_series_too | `tests/sequence.rs` | Through `next_number()`, the only way to take a number |
| an_unsaved_ledger_has_no_numbers | not ported | A `Ledger` only comes from the database, so there is no unsaved one |
| a_series_never_contains_the_separator | `tests/sequence.rs` |  |
| a_fiscal_year_keeps_the_series_it_started_with | `tests/sequence.rs` |  |
| a_fiscal_year_keeps_whether_it_is_numbered | `tests/sequence.rs` |  |
| an_entry_series_too_long_for_the_number_is_refused | `tests/sequence.rs` |  |
| verify_checks_every_series_entries_were_numbered_in | `tests/sequence.rs` | SQLite only, as in PHP: PostgreSQL refuses the raw writes |
| a_year_does_not_continue_a_document_counter | `tests/sequence.rs` |  |
| a_series_that_reads_as_false_numbers_the_whole_year | `tests/sequence.rs` |  |
| a_years_first_posting_takes_the_lock_every_setting_shares | `tests/sequence.rs` |  |
| numbers_swapped_between_two_years_are_reported | `tests/sequence.rs` | SQLite only, as in PHP: PostgreSQL refuses the raw writes |
| an_entry_deleted_from_the_middle_leaves_a_reported_gap | `tests/sequence.rs` | SQLite only, as in PHP: PostgreSQL refuses the raw writes |

## tests/Feature/WalletTest.php

| test | in | note |
| --- | --- | --- |
| a_user_cannot_withdraw_more_than_they_have | `tests/wallet.rs` |  |
| a_reversal_may_go_negative_and_is_reported | `tests/wallet.rs` |  |
| rows_without_a_party_are_their_own_balance | `tests/wallet.rs` |  |
| a_hold_is_placed_then_settled | `tests/wallet.rs` |  |
| a_released_hold_gives_the_money_back | `tests/wallet.rs` |  |
| a_hold_ends_for_a_party_hidden_by_a_global_scope | `tests/wallet.rs` | the crate never loads a party, so there is no scope to hide one: a plain release |
| a_contra_never_negative_account_is_guarded_on_its_own_side | `tests/wallet.rs` |  |
| a_never_negative_balance_is_guarded_per_currency | `tests/wallet.rs` |  |
| only_a_placement_made_by_place_can_end | `src/internal_tests.rs` | only code of the crate can make such a draft |
| a_hold_ends_after_its_party_row_is_deleted | `tests/wallet.rs` | the crate never reads the table of a party: a plain release |
| a_second_settle_elsewhere_says_the_hold_already_ended | `tests/wallet.rs` |  |
| a_hold_refuses_accounts_of_another_ledger | `tests/wallet.rs` |  |
| the_hold_purposes_belong_to_holds | `tests/wallet.rs` | the factory that takes them is private to the crate, so that call cannot be written |
| place_does_not_replay_a_hold_that_ended | `tests/wallet.rs` |  |
| a_hold_moves_money_between_liabilities_only | `tests/wallet.rs` |  |
| a_future_dated_deposit_does_not_fund_a_withdrawal_today | `tests/wallet.rs` |  |
| a_backdated_decrease_cannot_take_a_balance_negative_in_between | `tests/wallet.rs` |  |
| a_shortfall_hidden_by_a_future_deposit_is_reported | `tests/wallet.rs` |  |
| holds_record_who_placed_settled_and_released_them | `tests/wallet.rs` |  |
| settle_takes_the_paying_asset_out_at_its_own_carrying_value | `tests/wallet.rs` |  |
| a_hold_on_a_revalued_account_ends_at_its_carrying_value | `tests/wallet.rs` |  |
| a_reversed_revaluation_does_not_average_the_holds_it_touched | `tests/wallet.rs` |  |
| a_hold_placed_after_a_revaluation_on_its_date_was_not_revalued | `tests/wallet.rs` |  |
| a_row_backdated_behind_a_revaluation_stays_apart_from_the_holds | `tests/wallet.rs` |  |
| an_entry_written_after_a_revaluation_sorts_after_it_whatever_its_clock | `tests/wallet.rs` | the other host is an `Accounting` whose clock lags by hours, on the same day |
| each_hold_is_revalued_on_its_own | `tests/wallet.rs` |  |
| a_held_account_must_take_the_document_as_party | `tests/wallet.rs` |  |
| a_hold_does_not_end_when_other_rows_sit_under_its_document | `tests/wallet.rs` |  |
| a_base_currency_hold_does_not_end_when_other_rows_sit_under_its_document | `tests/wallet.rs` |  |
| a_hold_does_not_end_when_another_currency_sits_under_its_document | `tests/wallet.rs` |  |
| a_hold_ends_for_the_party_it_was_placed_for_whatever_became_of_its_alias | `tests/wallet.rs` | there is no morph map: the two aliases are two parties |
| a_base_currency_hold_settles_and_releases_at_its_amount | `tests/wallet.rs` |  |
| balance_locks_are_taken_in_one_order_however_the_lines_pair | `tests/wallet.rs` | a trigger writes down each lock, where PHP listens to the statements |
| reversing_a_run_dated_before_an_earlier_written_outcome_clears_what_it_left | `tests/wallet.rs` |  |
| a_document_that_cannot_be_a_party_is_not_held | `tests/wallet.rs` |  |
| a_revaluation_does_not_ask_for_holds_that_ended | `tests/wallet.rs` |  |
| hold_entries_are_not_reversed | `tests/wallet.rs` |  |
| a_failed_payout_goes_back_to_the_user_and_a_new_hold_retries_it | `tests/wallet.rs` |  |
| a_reversed_run_under_an_ended_hold_is_cleared_by_the_next_run | `tests/wallet.rs` |  |
| a_hold_is_placed_only_from_a_never_negative_balance | `tests/wallet.rs` |  |
| a_foreign_hold_is_settled_with_the_paying_accounts_carrying_value | `tests/wallet.rs` |  |
| never_negative_can_be_turned_on_after_use_but_not_off | `tests/wallet.rs` |  |

## tests/Feature/YearEndTest.php

| test | in | note |
| --- | --- | --- |
| soft_close_allows_only_adjusting_entries | `tests/year_end.rs` |  |
| a_soft_close_can_be_reopened_but_a_hard_close_cannot | `tests/year_end.rs` |  |
| a_hard_close_needs_earlier_periods_hard_closed | `tests/year_end.rs` |  |
| reversal_dating_and_adjustments | `tests/year_end.rs` |  |
| closing_a_year_moves_profit_into_retained_earnings | `tests/year_end.rs` |  |
| years_close_in_order_and_are_never_reversed | `tests/year_end.rs` |  |
| a_year_with_nothing_to_close_does_not_block_the_next | `tests/year_end.rs` |  |
| the_year_end_close_sweeps_the_years_own_rows_once_earlier_years_are_behind_a_hard_close | `tests/year_end.rs` |  |
| retained_earnings_must_be_a_plain_equity_account | `tests/year_end.rs` |  |
| retained_earnings_is_not_a_contra_account | `tests/year_end.rs` |  |
| soft_close_and_reopen_record_who_did_them | `tests/year_end.rs` |  |
| a_year_is_not_closed_before_it_ends | `tests/year_end.rs` |  |
| offsetting_years_still_close_in_order | `tests/year_end.rs` |  |
| a_hard_close_out_of_order_checks_every_year_it_covers | `tests/year_end.rs` |  |
| retained_earnings_must_be_usable | `tests/year_end.rs` |  |
| the_last_period_of_a_year_closes_only_after_the_year_end_close | `tests/year_end.rs` |  |
| an_early_year_end_close_is_capped_like_postings | `tests/year_end.rs` |  |
| without_sequential_closing_the_year_end_close_reaches_an_idle_last_month | `tests/year_end.rs` |  |
| every_run_of_a_year_closes_into_the_same_account | `tests/year_end.rs` |  |
