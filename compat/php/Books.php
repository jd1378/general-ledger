<?php

declare(strict_types=1);

namespace Compat;

use Carbon\Carbon;
use Carbon\CarbonImmutable;
use Illuminate\Config\Repository;
use Illuminate\Database\Connection;
use Illuminate\Database\DatabaseServiceProvider;
use Illuminate\Database\Events\ConnectionEstablished;
use Illuminate\Foundation\Application;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Facade;
use PDO;
use RuntimeException;

/** The PHP package, booted in a bare Laravel container on one SQLite or PostgreSQL connection. */
final class Books
{
    private const TABLES = 'accounting_sequences, accounting_balance_locks, accounting_period_balances, accounting_transfers, accounting_entries, accounting_periods, accounting_accounts, accounting_ledgers, accounting_currencies';

    private static bool $migrated = false;

    private function __construct(public readonly string $package, public readonly string $database)
    {
    }

    /**
     * @param  string  $database  "sqlite" (in memory), a path of an SQLite file, or "postgres://user:password@host:port/name"
     * @param  string|null  $src  read the package's classes from this copy of src/ (coverage.php makes one)
     */
    public static function open(string $package, string $database, ?string $src = null): self
    {
        require $package.'/vendor/autoload.php';
        if ($src !== null) {
            spl_autoload_register(function (string $class) use ($src): void {
                $file = $src.'/'.str_replace('\\', '/', substr($class, strlen('Jd1378\\Accounting\\'))).'.php';
                if (str_starts_with($class, 'Jd1378\\Accounting\\') && is_file($file)) {
                    require $file;
                }
            }, prepend: true);
        }
        date_default_timezone_set('UTC');

        // Never the package's own folder: Laravel writes caches below its base path.
        $app = new Application(sys_get_temp_dir().'/general-ledger-compat');
        $app->instance('config', new Repository([
            'app' => ['timezone' => 'UTC'],
            'database' => ['default' => 'books', 'connections' => ['books' => self::connection($database)]],
        ]));
        Facade::setFacadeApplication($app);
        $app->register(DatabaseServiceProvider::class);
        $app->register(\Jd1378\Accounting\AccountingServiceProvider::class);
        $app->boot();
        if (! self::isPostgres($database)) {
            // A new connection for each scenario: see reset().
            $app['events']->listen(ConnectionEstablished::class, fn (ConnectionEstablished $e) => $e->connection->getPdo()->setAttribute(PDO::ATTR_STATEMENT_CLASS, [WatchedStatement::class]));
        }

        return new self($package, $database);
    }

    /** Empty tables for the next scenario. An SQLite file or a PostgreSQL database is wiped: the name must contain "test". */
    public function reset(): void
    {
        if ($this->database === 'sqlite') {
            DB::purge();
            $this->migrate();

            return;
        }
        if (! str_contains(basename($this->database), 'test')) {
            throw new RuntimeException("Refusing to wipe {$this->database}: its name must contain 'test'.");
        }
        if (self::isPostgres($this->database)) {
            $db = $this->connect();
            if (! self::$migrated) {
                $db->unprepared('DROP SCHEMA public CASCADE; CREATE SCHEMA public');
                $this->migrate();
            } else {
                $db->unprepared("SET session_replication_role = 'replica'; TRUNCATE ".self::TABLES." RESTART IDENTITY; SET session_replication_role = 'origin'");
            }
        } else {
            DB::purge();
            file_put_contents($this->database, '');
            $this->migrate();
        }
        self::$migrated = true;
    }

    /** @return array<string, list<array<string, mixed>>> every row as it is stored */
    public function rows(): array
    {
        $rows = [];
        foreach (explode(', ', self::TABLES) as $table) {
            $rows[$table] = DB::table($table)->when($table === 'accounting_transfers', fn ($q) => $q->orderBy('id'))->get()->map(fn ($row) => (array) $row)->all();
        }

        return $rows;
    }

    public function connect(): Connection
    {
        while (DB::transactionLevel() > 0) {
            DB::rollBack();
        }

        return DB::connection();
    }

    public static function clock(string $at): void
    {
        $now = CarbonImmutable::parse($at)->utc();
        Carbon::setTestNow($now);
        CarbonImmutable::setTestNow($now);
    }

    private static function isPostgres(string $database): bool
    {
        return preg_match('/^(pgsql|postgres):/', $database) === 1;
    }

    private function migrate(): void
    {
        foreach (glob($this->package.'/database/migrations/*.php') as $file) {
            $migration = require $file;
            DB::transaction(fn () => $migration->up());
        }
    }

    /** @return array<string, mixed> */
    private static function connection(string $database): array
    {
        if (! self::isPostgres($database)) {
            return ['driver' => 'sqlite', 'database' => $database === 'sqlite' ? ':memory:' : $database, 'prefix' => '', 'foreign_key_constraints' => true];
        }
        $url = parse_url($database);

        return [
            'driver' => 'pgsql', 'host' => $url['host'], 'port' => $url['port'] ?? 5432, 'database' => ltrim($url['path'], '/'),
            'username' => $url['user'] ?? 'postgres', 'password' => $url['pass'] ?? '', 'charset' => 'utf8', 'prefix' => '', 'search_path' => 'public', 'sslmode' => 'disable',
        ];
    }
}
