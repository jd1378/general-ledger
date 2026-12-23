<?php

declare(strict_types=1);

namespace Compat;

/** Where two runs of one scenario differ. */
final class Comparison
{
    /** @var array<string, int> what a side could not express, by reason */
    public array $untypable = [];

    /**
     * @param  array{results: list<array<string, mixed>>, tables: array<string, array{columns: list<string>, rows: list<list<mixed>>}>}  $expected
     * @param  array{results: list<array<string, mixed>>, tables: array<string, array{columns: list<string>, rows: list<list<mixed>>}>}  $actual
     * @return iterable<array{at: string, path: string, expected: mixed, actual: mixed}> in the order of the scenario, the tables last
     */
    public function differences(array $expected, array $actual): iterable
    {
        yield from $this->results($expected['results'], $actual['results'], '');
        foreach ($expected['tables'] as $table => ['columns' => $columns, 'rows' => $rows]) {
            $others = $actual['tables'][$table]['rows'] ?? [];
            foreach ($rows as $i => $row) {
                $other = $others[$i] ?? null;
                if ($other === null) {
                    yield ['at' => "table {$table}", 'path' => "row {$i} is missing", 'expected' => $row, 'actual' => null];

                    break;
                }
                foreach ($columns as $c => $column) {
                    if (! self::same($row[$c], $other[$c] ?? null)) {
                        yield ['at' => "table {$table}", 'path' => "row {$i} ({$row[0]}".(is_scalar($row[1]) ? ", {$row[1]}" : '').").{$column}", 'expected' => $row[$c], 'actual' => $other[$c] ?? null];
                    }
                }
            }
            if (count($others) > count($rows)) {
                yield ['at' => "table {$table}", 'path' => 'row '.count($rows).' is one too many', 'expected' => null, 'actual' => $others[count($rows)]];
            }
        }
    }

    private function results(array $expected, array $actual, string $prefix): iterable
    {
        foreach ($expected as $i => $result) {
            $other = $actual[$i] ?? null;
            if (isset($other['untypable'])) {
                $this->untypable[$other['untypable']] = ($this->untypable[$other['untypable']] ?? 0) + 1;
            } elseif (isset($result['ops'], $other['ops'])) {
                yield from $this->results($result['ops'], $other['ops'], "{$prefix}{$i}.");
                yield from self::walk($result['end'], $other['end'], $prefix.$i, 'end');
            } else {
                yield from self::walk($result, $other, $prefix.$i, '');
            }
        }
    }

    private static function walk(mixed $expected, mixed $actual, string $at, string $path): iterable
    {
        if (! is_array($expected) || ! is_array($actual) || array_is_list($expected) !== array_is_list($actual)) {
            if (! self::same($expected, $actual)) {
                yield ['at' => $at, 'path' => $path, 'expected' => $expected, 'actual' => $actual];
            }

            return;
        }
        // The driver's text is not ours.
        unset($expected['driver_message'], $actual['driver_message']);
        if (($expected['error'] ?? null) !== ($actual['error'] ?? null)) {
            yield ['at' => $at, 'path' => $path, 'expected' => $expected, 'actual' => $actual];

            return;
        }
        foreach ($expected + $actual as $key => $_) {
            yield from self::walk($expected[$key] ?? null, $actual[$key] ?? null, $at, ltrim("{$path}.{$key}", '.'));
        }
    }

    /** A time PostgreSQL stamps is only known to be there. */
    private static function same(mixed $a, mixed $b): bool
    {
        return $a === $b || ($a === 'database clock' && $b !== null) || ($b === 'database clock' && $a !== null);
    }
}
