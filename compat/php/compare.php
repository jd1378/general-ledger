<?php

declare(strict_types=1);

/*
 * Compares two outputs of the runners, scenario by scenario, and shows where
 * each one first differs: the operation, the field and both values.
 *
 *   php compare.php scenarios.jsonl expected.jsonl actual.jsonl [--all]
 */

namespace Compat;

require __DIR__.'/load.php';

$files = array_values(array_filter(array_slice($argv, 1), fn (string $a) => ! str_starts_with($a, '--')));
$all = in_array('--all', $argv, true);
$read = function (string $file): iterable {
    foreach (new \SplFileObject($file) as $line) {
        if (trim($line) !== '') {
            yield json_decode($line, true, 512, JSON_THROW_ON_ERROR);
        }
    }
};
$short = fn (mixed $value) => mb_strimwidth(encode($value), 0, 700, ' ...');

$comparison = new Comparison();
$both = new \MultipleIterator(\MultipleIterator::MIT_NEED_ANY);
foreach ($files as $file) {
    $both->attachIterator($read($file));
}
$different = $scenarios = $operations = 0;
foreach ($both as [$scenario, $expected, $actual]) {
    $scenarios++;
    if ($expected === null || $actual === null || $scenario['name'] !== $expected['name'] || $scenario['name'] !== $actual['name']) {
        exit("The files do not hold the same scenarios: {$scenario['name']}, ".($expected['name'] ?? 'nothing').', '.($actual['name'] ?? 'nothing')."\n");
    }
    $operations += count($scenario['ops']);
    $found = false;
    foreach ($comparison->differences($expected, $actual) as $d) {
        $different += $found ? 0 : 1;
        $found = true;
        $op = $scenario;
        foreach (is_numeric($d['at'][0]) ? explode('.', $d['at']) : [] as $i) {
            $op = $op['ops'][(int) $i];
        }
        echo "{$scenario['name']} {$d['at']}".($op === $scenario ? '' : ' '.$short($op))."\n    {$d['path']}\n    expected {$short($d['expected'])}\n    actual   {$short($d['actual'])}\n";
        if (! $all) {
            break;
        }
    }
}
foreach ($comparison->untypable as $reason => $n) {
    echo "not expressible {$n} times: {$reason}\n";
}
echo "{$different} of {$scenarios} scenarios differ ({$operations} operations)\n";
exit($different === 0 ? 0 : 1);
