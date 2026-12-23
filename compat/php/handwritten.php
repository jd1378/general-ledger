<?php

declare(strict_types=1);

/*
 * The scenarios of Handwritten.php, one per line.
 *
 *   php handwritten.php --package=/path/to/laravel-accounting [--big] [name ...] > scenarios.jsonl
 */

namespace Compat;

require __DIR__.'/load.php';

$options = getopt('', ['package:', 'big'], $rest);
require ($options['package'] ?? exit("--package is the path of the PHP package\n")).'/vendor/autoload.php';
$names = array_slice($argv, $rest);
foreach (Handwritten::all() as $name => $scenario) {
    if ($names === [] ? isset($options['big']) === str_starts_with($name, 'big-') : in_array($name, $names, true)) {
        echo encode($scenario), "\n";
    }
}
