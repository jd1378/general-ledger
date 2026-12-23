<?php

declare(strict_types=1);

/*
 * Runs scenarios (one JSON document per file, or one per line on standard
 * input) and prints one line of JSON for each: {"name", "results", "tables"}.
 *
 *   php run.php --package=/path/to/laravel-accounting [--database=sqlite] [scenario.json ...]
 *
 * --database: sqlite (in memory), an SQLite file, or postgres://user:password@host:port/name. It is emptied before each
 * scenario, but not before one that has a "state": that one goes on where the run that returned the state stopped.
 * A scenario with "keep" returns the "state" instead of the tables, and with "export" the raw "rows" too.
 * --src and --hits: see coverage.php.
 */

namespace Compat;

require __DIR__.'/load.php';

$options = getopt('', ['package:', 'database:', 'src:', 'hits:'], $rest);
$files = array_slice($argv, $rest);
$books = Books::open($options['package'] ?? exit("--package is the path of the PHP package\n"), $options['database'] ?? 'sqlite', $options['src'] ?? null);

$scenarios = $files === [] ? (function () {
    while (($line = fgets(STDIN)) !== false) {
        yield $line;
    }
})() : array_map(file_get_contents(...), $files);

$last = null;
foreach ($scenarios as $json) {
    $scenario = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
    if ($scenario['name'] !== $last) {
        // An id a scenario planted ahead of the clock would carry the ids of all later scenarios with it.
        (new \ReflectionProperty(\Symfony\Component\Uid\Ulid::class, 'time'))->setValue(null, '');
        $last = $scenario['name'];
    }
    if (! isset($scenario['state'])) {
        $books->reset();
    }
    $runner = new Runner($scenario['state'] ?? []);
    $runner->configure($scenario['config'] ?? []);
    $results = array_map($runner->run(...), $scenario['ops']);
    $rest = $scenario['keep'] ?? false ? ['state' => $runner->state()] : ['tables' => (new Dump($runner->names))->tables()];
    if ($scenario['export'] ?? false) {
        $rest['rows'] = $books->rows();
    }
    echo encode(['name' => $scenario['name'], 'results' => $results] + $rest), "\n";
}
if (isset($options['hits'])) {
    file_put_contents($options['hits'], json_encode(Coverage::$lines));
}
