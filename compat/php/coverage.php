<?php

declare(strict_types=1);

/*
 * What the scenarios reach in the PHP package.
 *
 *   php coverage.php instrument --package=PATH --dir=DIR    writes DIR/src and DIR/lines.json
 *   php run.php --package=PATH --src=DIR/src --hits=DIR/hits-1.json ...
 *   php coverage.php report --package=PATH --dir=DIR        lists the lines no run reached
 */

namespace Compat;

require __DIR__.'/load.php';

$command = $argv[1] ?? '';
$options = [];
foreach (array_slice($argv, 2) as $argument) {
    [$name, $value] = explode('=', ltrim($argument, '-'), 2) + [1 => ''];
    $options[$name] = $value;
}
$dir = $options['dir'];

if ($command === 'instrument') {
    require $options['package'].'/vendor/autoload.php';
    file_put_contents("{$dir}/lines.json", json_encode(Coverage::instrument($options['package'].'/src', "{$dir}/src")));
} elseif ($command === 'report') {
    $all = json_decode(file_get_contents("{$dir}/lines.json"), true);
    $hits = [];
    foreach (glob("{$dir}/hits-*.json") as $file) {
        $hits += json_decode(file_get_contents($file), true);
    }
    $missed = array_values(array_filter($all, fn (string $line) => ! isset($hits[$line])));
    foreach ($missed as $line) {
        [$file, $number] = explode(':', $line);
        echo str_pad($line, 45), ' ', substr(trim(file($options['package']."/src/{$file}")[(int) $number - 1]), 0, 150), "\n";
    }
    printf("%d of %d lines reached\n", count($all) - count($missed), count($all));
} else {
    exit("instrument or report\n");
}
