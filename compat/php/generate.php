<?php

declare(strict_types=1);

/*
 * Writes one random scenario per seed, one per line.
 *
 *   php generate.php --package=/path/to/laravel-accounting --seeds=1-200 [--length=90] > scenarios.jsonl
 */

namespace Compat;

require __DIR__.'/load.php';

$options = getopt('', ['package:', 'seeds:', 'length:']);
$books = Books::open($options['package'] ?? exit("--package is the path of the PHP package\n"), 'sqlite');
[$from, $to] = array_map(intval(...), explode('-', $options['seeds'] ?? '1')) + [1 => null];
for ($seed = $from; $seed <= ($to ?? $from); $seed++) {
    $books->reset();
    echo encode((new Generator($seed))->scenario((int) ($options['length'] ?? 90))), "\n";
}
