<?php

declare(strict_types=1);

namespace Compat;

use Illuminate\Support\Facades\DB;

/**
 * Every accounting table, with ids replaced by names and rows in an order
 * that does not depend on ids. Stored text stays as it is, fingerprints too.
 * Two hashes are taken over ids (a reversal's fingerprint, a period's
 * checksum): they are computed again here and shown as "verified" or "wrong".
 */
final class Dump
{
    private const FLAGS = ['contra', 'is_postable', 'revaluable', 'never_negative', 'is_adjustment', 'is_reversal', 'reversed_is_reversal'];

    /** The PostgreSQL triggers stamp these with the database's own clock. */
    private const STAMPED = ['accounting_entries' => ['created_at'], 'accounting_periods' => ['soft_closed_at', 'reopened_at', 'closed_at']];

    private const COLUMNS = [
        'accounting_currencies' => ['code', 'decimals', 'name'],
        'accounting_ledgers' => ['id', 'owner_type', 'owner_id', 'name', 'base_currency', 'timezone', 'starts_on', 'calendar', 'fiscal_year_start_month', 'exchange_account', 'created_at', 'updated_at'],
        'accounting_accounts' => ['id', 'name', 'type', 'contra', 'parent_id', 'is_postable', 'parties', 'fixed_currency', 'revaluable', 'never_negative', 'archived_at', 'meta', 'created_at', 'updated_at'],
        'accounting_periods' => ['id', 'fiscal_year', 'starts_on', 'ends_before', 'status', 'soft_closed_at', 'soft_closed_by_type', 'soft_closed_by_id', 'reopened_at', 'reopened_by_type', 'reopened_by_id',
            'closed_at', 'closed_by_type', 'closed_by_id', 'entry_count', 'checksum', 'created_at'],
        'accounting_entries' => ['id', 'ledger_id', 'period_id', 'number', 'entry_date', 'description', 'source_type', 'source_id', 'purpose', 'fingerprint', 'transfer_count', 'is_adjustment',
            'reverses_entry_id', 'is_reversal', 'reversed_is_reversal', 'actor_type', 'actor_id', 'meta', 'created_at'],
        'accounting_transfers' => ['entry_id', 'seq', 'ledger_id', 'entry_date', 'debit_account_id', 'debit_party_type', 'debit_party_id', 'credit_account_id', 'credit_party_type', 'credit_party_id',
            'currency', 'base_currency', 'amount', 'base_amount', 'kind', 'debit_memo', 'credit_memo'],
        'accounting_period_balances' => ['period_id', 'account_id', 'currency', 'party_key', 'net_amount', 'base_debit', 'base_credit'],
        'accounting_balance_locks' => ['account_id', 'currency', 'party_key', 'version'],
        'accounting_sequences' => ['ledger_id', 'series', 'scope', 'next_value'],
    ];

    public function __construct(private readonly Names $names)
    {
    }

    /** @return array<string, array{columns: list<string>, rows: list<list<mixed>>}> */
    public function tables(): array
    {
        $out = [];
        foreach (self::COLUMNS as $table => $columns) {
            $rows = DB::table($table)
                // In the order written, and transfers of one entry together.
                ->when($table === 'accounting_transfers', fn ($q) => $q->orderBy('id'))
                ->when($table === 'accounting_entries', fn ($q) => $q->orderByRaw('coalesce((select min(t.id) from accounting_transfers t where t.entry_id = accounting_entries.id), 0)')->orderBy('id'))
                ->get()->map(fn ($r) => (array) $r)->all();
            $hashes = match ($table) {
                'accounting_entries' => array_map($this->fingerprint(...), $rows),
                'accounting_periods' => array_map($this->checksum(...), $rows),
                default => [],
            };
            $shown = [];
            foreach ($rows as $i => $row) {
                $shown[] = array_map(fn (string $c) => match (true) {
                    in_array($c, ['fingerprint', 'checksum'], true) => $hashes[$i],
                    $row[$c] === null => null,
                    in_array($c, self::FLAGS, true) => (bool) $row[$c],
                    str_ends_with($c, '_at') => $this->time($table, $c, (string) $row[$c]),
                    default => $this->names->replace($row[$c]),
                }, $columns);
            }
            if (! in_array($table, ['accounting_transfers', 'accounting_entries'], true)) {
                usort($shown, fn (array $a, array $b) => strcmp(json_encode($a), json_encode($b)));
            }
            $out[substr($table, strlen('accounting_'))] = ['columns' => $columns, 'rows' => $shown];
        }

        return $out;
    }

    private function time(string $table, string $column, string $value): string
    {
        if (DB::connection()->getDriverName() !== 'pgsql') {
            return $value;
        }
        if (in_array($column, self::STAMPED[$table] ?? [], true)) {
            return 'database clock';
        }

        // PostgreSQL shows a fraction without its trailing zeros.
        return in_array($table, ['accounting_ledgers'], true) || ($table === 'accounting_accounts' && $column !== 'archived_at')
            ? $value : str_pad(str_contains($value, '.') ? $value : "{$value}.", 26, '0');
    }

    /** @param  array<string, mixed>  $entry */
    private function fingerprint(array $entry): string
    {
        if ($entry['reverses_entry_id'] === null) {
            return $entry['fingerprint'];
        }
        $parts = DB::table('accounting_transfers as t')
            ->join('accounting_accounts as d', 'd.id', '=', 't.debit_account_id')->join('accounting_accounts as c', 'c.id', '=', 't.credit_account_id')
            ->where('t.entry_id', $entry['id'])
            ->get(['d.code as d', 't.debit_party_type as dt', 't.debit_party_id as di', 'c.code as c', 't.credit_party_type as ct', 't.credit_party_id as ci', 't.currency', 't.amount', 't.base_amount', 't.kind'])
            ->map(fn ($t) => json_encode(['t', $t->d, $t->dt, $t->di, $t->c, $t->ct, $t->ci, $t->currency, $t->amount, $t->base_amount, $t->kind]))->all();
        sort($parts, SORT_STRING);

        return hash('sha256', json_encode(['v4', $entry['reverses_entry_id'], (bool) $entry['is_adjustment'], $parts])) === $entry['fingerprint'] ? 'verified' : 'wrong';
    }

    /** @param  array<string, mixed>  $period */
    private function checksum(array $period): ?string
    {
        if ($period['checksum'] === null) {
            return null;
        }
        $rows = DB::table('accounting_period_balances')->where('period_id', $period['id'])->get()
            ->map(fn ($r) => [$r->account_id, $r->currency, $r->party_key, $r->net_amount, $r->base_debit, $r->base_credit])->all();
        usort($rows, fn (array $a, array $b) => strcmp($a[0], $b[0]) ?: strcmp($a[1], $b[1]) ?: strcmp($a[2], $b[2]));
        $text = json_encode([$period['entry_count']]).implode('', array_map(fn (array $r) => "\n".json_encode($r), $rows));

        return hash('sha256', $text) === $period['checksum'] ? 'verified' : 'wrong';
    }
}
