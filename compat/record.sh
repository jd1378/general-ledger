#!/bin/sh
# Records tests/fixtures/compat.jsonl again: what PHP does with a choice of the scenarios. See README.md.
#   record.sh PHP_PACKAGE POSTGRES_URL     (an empty database that may be wiped, with "test" in its name)
set -eu
package=$1 postgres=$2
root=$(cd "$(dirname "$0")/.." && pwd)
compat=${COMPAT:-"cargo run --quiet --locked --manifest-path $root/Cargo.toml --example compat --"}
scenarios=$(mktemp) recorded=$(mktemp)
trap 'rm -f "$scenarios" "$recorded"' EXIT

php "$root/compat/php/handwritten.php" --package="$package" \
    everyday text meta input chart currencies 'ledger settings' 'an owner that cannot be stored 0' \
    'an owner that cannot be stored 3' exchange 'no exchange account' 'largest numbers' 'the line limit' periods \
    'periods out of order' 'closed early' 'stray certificate rows' dates 'today in Asia/Tehran' \
    'year end jalali' 'years in order' 'a year that nets to zero' revaluation 'revaluation up to the limit' \
    'revaluation under two later reversals' 'revaluation in closed periods' holds 'a hold ended by a clock that is behind' \
    'false placements' 'never negative' 'never negative and contra' numbering 'a series documents used' \
    'a rolled back posting gives its number back' isolation 'one transaction' purge \
    'a party type with a colon' 'a revaluation id ahead of the clock' 'tampered: a base amount changed' \
    'tampered: a period is missing' 'tampered: only the periods of a ledger are left' 'tampered: a false year-end close' \
    'tampered: a false revaluation' \
    'tampered: a reversal that is no mirror' 'tampered: a checksum' 'tampered: a gap' > "$scenarios"
php "$root/compat/php/generate.php" --package="$package" --seeds=1-2 >> "$scenarios"

$compat record --postgres="$postgres" --php="php $root/compat/php/run.php --package=$package" \
    --hand-over='everyday,holds,year end jalali,seed-1' < "$scenarios" > "$recorded"
cat "$recorded" > "$root/tests/fixtures/compat.jsonl"
