<?php

declare(strict_types=1);

namespace Compat;

use Illuminate\Support\Facades\DB;

/**
 * Ids differ from run to run, so everything a scenario returns names them: a
 * ledger or an entry by its alias, an account as "L1/1100", a period as
 * "L1/2026-03", a transfer as "e1#2" (entry and seq).
 */
final class Names
{
    private const ULID = '/(?<![0-9a-z])[0-7][0-9a-hjkmnp-tv-z]{25}(?![0-9a-z])/';

    /** @param  array<string, string>  $names  id => name */
    public function __construct(private array $names = [])
    {
    }

    /** @return array<string, string> */
    public function all(): array
    {
        return $this->names;
    }

    /** The first name stays: a replay returns an entry that has one. */
    public function set(string $id, string $name): void
    {
        $this->names[$id] ??= $name;
    }

    public function of(string $id): ?string
    {
        if (isset($this->names[$id])) {
            return $this->names[$id];
        }
        foreach (['accounting_accounts' => 'code', 'accounting_periods' => 'key'] as $table => $column) {
            $row = DB::table($table)->where('id', $id)->first(['ledger_id', $column]);
            if ($row !== null) {
                return $this->names[$id] = $this->of($row->ledger_id).'/'.$row->{$column};
            }
        }

        return null;
    }

    public function id(string $name): ?string
    {
        $id = array_search($name, $this->names, true);
        if ($id !== false) {
            return $id;
        }
        [$ledger, $key] = explode('/', $name, 2) + [1 => ''];
        $ledger = array_search($ledger, $this->names, true);
        foreach (['accounting_accounts' => 'code', 'accounting_periods' => 'key'] as $table => $column) {
            $id = $ledger === false ? null : DB::table($table)->where('ledger_id', $ledger)->where($column, $key)->value('id');
            if ($id !== null) {
                return $id;
            }
        }

        return null;
    }

    public function transfer(int $id): ?string
    {
        $row = DB::table('accounting_transfers')->where('id', $id)->first(['entry_id', 'seq']);

        return $row === null ? null : $this->of($row->entry_id)."#{$row->seq}";
    }

    public function replace(mixed $value): mixed
    {
        return match (true) {
            is_array($value) => array_map($this->replace(...), $value),
            is_string($value) => preg_replace_callback(self::ULID, fn ($m) => $this->of($m[0]) ?? 'an unknown id', $value) ?? $value,
            default => $value,
        };
    }
}
