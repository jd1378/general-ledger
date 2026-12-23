<?php

declare(strict_types=1);

/*
 * Runs scenarios (one JSON document per file, or one per line on standard
 * input) and prints one line of JSON for each: {"name", "results", "tables"}.
 *
 *   php run.php --package=/path/to/laravel-accounting [--database=sqlite] [scenario.json ...]
 *
 * --database: sqlite (in memory), an SQLite file, or pgsql://user:password@host:port/name. It is emptied before each scenario.
 * --continue: do not empty the database first, and start from the "state" the
 * scenario carries. With --state the output has that state for the next run.
 * --src and --hits: see coverage.php.
 */

namespace Compat;

require __DIR__.'/load.php';

$options = getopt('', ['package:', 'database:', 'src:', 'hits:', 'continue', 'state'], $rest);
$files = array_slice($argv, $rest);
$books = Books::open($options['package'] ?? exit("--package is the path of the PHP package\n"), $options['database'] ?? 'sqlite', $options['src'] ?? null);

$scenarios = $files === [] ? (function () {
    while (($line = fgets(STDIN)) !== false) {
        yield $line;
    }
})() : array_map(file_get_contents(...), $files);

foreach ($scenarios as $json) {
    $scenario = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
    if (! isset($options['continue'])) {
        $books->reset();
    }
    $runner = new Runner($scenario['state'] ?? []);
    $runner->configure($scenario['config'] ?? []);
    $results = array_map($runner->run(...), $scenario['ops']);
    $tables = (new Dump($runner->names))->tables();
    echo encode(['name' => $scenario['name'], 'results' => $results, 'tables' => $tables] + (isset($options['state']) ? ['state' => $runner->state()] : [])), "\n";
}
if (isset($options['hits'])) {
    file_put_contents($options['hits'], json_encode(Coverage::$lines));
}
