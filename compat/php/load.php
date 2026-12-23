<?php

declare(strict_types=1);

namespace Compat;

ini_set('memory_limit', '1G');

spl_autoload_register(function (string $class): void {
    $file = __DIR__.'/'.substr($class, strlen('Compat\\')).'.php';
    if (str_starts_with($class, 'Compat\\') && is_file($file)) {
        require $file;
    }
});

function encode(mixed $value): string
{
    return json_encode($value, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION);
}
