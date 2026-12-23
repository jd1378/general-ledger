<?php

declare(strict_types=1);

namespace Compat;

use PDOStatement;

/**
 * SQLite reports a sum past 64 bits when it reaches the row. PDO's fetchAll()
 * then raises nothing and returns the rows before it, so the package answers
 * with part of a report. This notices it, for the comparison to know.
 */
final class WatchedStatement extends PDOStatement
{
    public static bool $wasCutShort = false;

    protected function __construct()
    {
    }

    public function fetch(mixed ...$args): mixed
    {
        return $this->watched(parent::fetch(...$args));
    }

    public function fetchAll(mixed ...$args): array
    {
        return $this->watched(parent::fetchAll(...$args));
    }

    private function watched(mixed $result): mixed
    {
        self::$wasCutShort = self::$wasCutShort || ! in_array($this->errorCode(), [null, '', '00000'], true);

        return $result;
    }
}
