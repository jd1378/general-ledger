<?php

declare(strict_types=1);

namespace Compat;

use Brick\Math\BigInteger;
use Brick\Math\RoundingMode;
use Illuminate\Support\Facades\DB;
use InvalidArgumentException;
use Jd1378\Accounting\Accounting;
use Jd1378\Accounting\Allocation;
use Jd1378\Accounting\Exceptions\AccountingException;
use Jd1378\Accounting\Exceptions\InsufficientBalance;
use Jd1378\Accounting\Models\Account;
use Jd1378\Accounting\Models\Currency;
use Jd1378\Accounting\Models\Entry;
use Jd1378\Accounting\Models\Ledger;
use Jd1378\Accounting\Models\Period;
use Jd1378\Accounting\Periods\JalaliMonthlyCalendar;
use Jd1378\Accounting\Periods\MonthlyCalendar;
use Jd1378\Accounting\Posting\EntryDraft;
use Jd1378\Accounting\Posting\PairedTransfer;
use Jd1378\Accounting\Posting\ResolvedLine;
use Jd1378\Accounting\Reports\Balance;
use Jd1378\Accounting\Reports\StatementLine;
use Jd1378\Accounting\Reports\TrialBalanceRow;
use Jd1378\Accounting\Sequences\SequenceAllocator;
use LogicException;
use OverflowException;
use PDOException;
use RuntimeException;
use Throwable;

/** Runs the operations of a scenario (compat/README.md) and names every id in what they return. */
final class Runner
{
    public const CALENDARS = ['monthly' => MonthlyCalendar::class, 'jalali' => JalaliMonthlyCalendar::class];

    private const DEFAULTS = [
        'calendar' => 'monthly', 'fiscal_year_start_month' => 1, 'exchange_account' => null, 'max_line_amount' => 100_000_000_000_000, 'max_future_days' => 31,
        'sequential_close' => true, 'allow_early_close' => false, 'numbering' => false, 'series' => 'JE',
    ];

    public readonly Accounting $accounting;

    public readonly Names $names;

    /** @var array<string, mixed> */
    private array $settings = self::DEFAULTS;

    /** @var array<string, string> what a scenario calls a ledger => its id */
    private array $ledgers = [];

    /** @var array<string, Ledger> by id, as last read: a purged ledger is still named by its model */
    private static array $models = [];

    /** @var array<string, string> what a scenario calls an entry => its id */
    private array $entries = [];

    /** @param  array{ledgers?: array<string, string>, entries?: array<string, string>, names?: array<string, string>, settings?: array<string, mixed>}  $state  of a run on the same database, to continue it */
    public function __construct(array $state = [])
    {
        $this->accounting = app(Accounting::class);
        $this->names = new Names($state['names'] ?? []);
        $this->ledgers = $state['ledgers'] ?? [];
        foreach (Ledger::query()->whereKey(array_values($this->ledgers))->get() as $ledger) {
            self::$models[$ledger->id] = $ledger;
        }
        $this->entries = $state['entries'] ?? [];
        $this->configure($state['settings'] ?? []);
    }

    /** @return array<string, mixed> */
    public function state(): array
    {
        return ['ledgers' => $this->ledgers, 'entries' => $this->entries, 'names' => $this->names->all(), 'settings' => $this->settings];
    }

    /** @param  array<string, mixed>  $settings */
    public function configure(array $settings): void
    {
        $this->settings = array_merge($this->settings, $settings);
        $s = $this->settings;
        config(['accounting' => [
            'connection' => null,
            'run_migrations' => true,
            'calendar' => self::CALENDARS[$s['calendar']] ?? $s['calendar'],
            'fiscal_year_start_month' => $s['fiscal_year_start_month'],
            'exchange' => ['account' => $s['exchange_account']],
            'posting' => ['max_line_amount' => $s['max_line_amount'], 'max_future_days' => $s['max_future_days']],
            'periods' => ['sequential_close' => $s['sequential_close'], 'allow_early_close' => $s['allow_early_close']],
            'numbering' => ['enabled' => $s['numbering'], 'series' => $s['series']],
            'invariants' => [],
        ]]);
    }

    /**
     * @param  array<string, mixed>  $op
     * @return array<string, mixed> what it returned, or {"error": class, "message": ..., fields}, or {"skipped": alias} when it names something an earlier refusal left out
     */
    public function run(array $op): array
    {
        if (isset($op['at'])) {
            Books::clock($op['at']);
        }
        WatchedStatement::$wasCutShort = false;
        try {
            $result = $this->{'op'.str_replace('_', '', ucwords($op['op'], '_'))}($op);
        } catch (Skipped $e) {
            $result = ['skipped' => $e->getMessage()];
        } catch (NeverRead $e) {
            $result = ['untypable' => $e->getMessage()];
        } catch (Throwable $e) {
            $result = self::error($e);
        }
        $result += WatchedStatement::$wasCutShort ? ['cut_short' => true] : [];

        return $this->names->replace($result);
    }

    /** @return array<string, mixed> */
    private static function error(Throwable $e): array
    {
        return match (true) {
            $e instanceof InsufficientBalance => ['error' => 'InsufficientBalance', 'message' => $e->getMessage(), 'account' => $e->accountCode, 'currency' => $e->currency,
                'party' => $e->partyId === null ? null : [$e->partyType, $e->partyId], 'lowest' => $e->lowest, 'date' => $e->date],
            $e instanceof AccountingException => ['error' => class_basename($e), 'message' => $e->getMessage()],
            $e instanceof InvalidArgumentException => ['error' => 'InvalidArgument', 'message' => $e->getMessage()],
            $e instanceof LogicException => ['error' => 'Logic', 'message' => $e->getMessage()],
            $e instanceof OverflowException => ['error' => 'Overflow', 'message' => $e->getMessage()],
            // The text is the driver's: only the fact is compared.
            $e instanceof PDOException => ['error' => 'Database', 'driver_message' => $e->getMessage()],
            default => throw new RuntimeException('The scenario cannot be run: '.$e->getMessage(), 0, $e),
        };
    }

    // ---- Setup -----------------------------------------------------------

    private function opConfigure(array $op): array
    {
        $this->configure($op['set']);

        return ['done' => true];
    }

    private function opDefineCurrency(array $op): array
    {
        return self::currency($this->accounting->defineCurrency($op['code'], $op['decimals'], $op['name'] ?? null));
    }

    private function opUpdateCurrency(array $op): array
    {
        $currency = Currency::query()->find($op['code']) ?? throw new Skipped($op['code']);
        $currency->update($op['set']);

        return self::currency($currency);
    }

    private function opDeleteCurrency(array $op): array
    {
        (Currency::query()->find($op['code']) ?? throw new Skipped($op['code']))->delete();

        return ['done' => true];
    }

    private function opCreateLedger(array $op): array
    {
        $calendar = $op['calendar'] ?? null;
        $ledger = $this->accounting->createLedger(
            $op['name'], $op['base'], $op['starts_on'], $op['timezone'], Ref::make($op['owner'] ?? null),
            $calendar === null ? null : self::CALENDARS[$calendar] ?? $calendar, $op['fiscal_year_start_month'] ?? null, $op['exchange_account'] ?? null,
        );
        $this->ledgers[$op['as']] = $ledger->id;
        self::$models[$ledger->id] = $ledger;
        $this->names->set($ledger->id, $op['as']);

        return ['ledger' => $op['as']];
    }

    private function opUpdateLedger(array $op): array
    {
        $set = $op['set'];
        if (isset($set['calendar'])) {
            $set['calendar'] = self::CALENDARS[$set['calendar']] ?? $set['calendar'];
        }
        if (array_key_exists('owner', $set)) {
            // What owner()->associate() sets; that needs a class for the type of the owner before.
            [$set['owner_type'], $set['owner_id']] = $set['owner'] ?? [null, null];
            unset($set['owner']);
        }
        $this->ledger($op)->update($set);

        return ['done' => true];
    }

    private function opSeedChart(array $op): array
    {
        $this->accounting->seedChart($this->ledger($op), $op['chart']);

        return ['done' => true];
    }

    private function opUpdateAccount(array $op): array
    {
        $ledger = $this->ledger($op);
        $set = $op['set'];
        if (isset($set['parent'])) {
            $set['parent_id'] = $this->ledger(['ledger' => $op['parent_of'] ?? $op['ledger']])->account($set['parent'])->id;
        } elseif (array_key_exists('parent', $set)) {
            $set['parent_id'] = null;
        }
        unset($set['parent']);
        $account = $ledger->account($op['account']);
        if (array_key_exists('archived', $set)) {
            // The application writes this column: the crate's archived(true) keeps the time of an account already archived.
            $set['archived_at'] = $set['archived'] ? $account->archived_at ?? now() : null;
            unset($set['archived']);
        }
        $account->update($set);

        return ['done' => true];
    }

    private function opPurge(array $op): array
    {
        // A copy: the model given is marked as gone, and a later operation still names the ledger.
        $this->accounting->purgeLedger(clone $this->ledger($op));

        return ['done' => true];
    }

    // ---- Writing ---------------------------------------------------------

    private function opPost(array $op): array
    {
        return $this->entry($op, $this->accounting->post($this->ledger($op), $this->draft($op)));
    }

    private function opPreview(array $op): array
    {
        $preview = $this->accounting->preview($this->ledger($op), $this->draft($op));

        return [
            'journal' => $preview->journal(),
            'lines' => array_map(fn (ResolvedLine $l) => [$l->accountCode, self::party($l->partyType, $l->partyId), $l->currency, $l->amount, $l->baseAmount, $l->memo, $l->kind->value], $preview->lines),
            'transfers' => array_map(fn (PairedTransfer $t) => [
                [$t->debit->accountCode, self::party($t->debit->partyType, $t->debit->partyId), $t->debit->memo],
                [$t->credit->accountCode, self::party($t->credit->partyType, $t->credit->partyId), $t->credit->memo],
                $t->currency, $t->amount, $t->baseAmount, $t->kind->value,
            ], $preview->transfers),
        ];
    }

    private function opReverse(array $op): array
    {
        $entry = (new Entry())->newFromBuilder(['id' => $this->entries[$op['entry']] ?? throw new Skipped($op['entry'])]);

        return $this->entry($op, $this->accounting->reverse($this->ledger($op), $entry, $op['reason'], Ref::make($op['actor'] ?? null), $op['date'] ?? null));
    }

    private function opHoldPlace(array $op): array
    {
        $from = isset($op['from_of']) ? $this->ledger(['ledger' => $op['from_of']])->account($op['from']) : $op['from'];

        return $this->entry($op, $this->accounting->holds($this->ledger($op))->place(Ref::make($op['source']), $from, $op['held_in'], $op['amount'],
            Ref::make($op['party'] ?? null), $op['currency'] ?? null, $op['base'] ?? null, $op['description'] ?? null, Ref::make($op['actor'] ?? null)));
    }

    private function opHoldSettle(array $op): array
    {
        return $this->entry($op, $this->accounting->holds($this->ledger($op))->settle(Ref::make($op['source']), $op['paid_from'], $op['description'] ?? null,
            Ref::make($op['actor'] ?? null), $op['paid_base'] ?? null));
    }

    private function opHoldRelease(array $op): array
    {
        return $this->entry($op, $this->accounting->holds($this->ledger($op))->release(Ref::make($op['source']), $op['description'] ?? null, Ref::make($op['actor'] ?? null)));
    }

    private function opHoldStatus(array $op): array
    {
        return ['status' => $this->accounting->holds($this->ledger($op))->status(Ref::make($op['source']))];
    }

    private function opNextNumber(array $op): array
    {
        $number = $this->accounting->nextNumber($this->ledger($op), $op['series'], $op['scope']);

        return ['number' => $number, 'text' => SequenceAllocator::format($op['series'], $op['scope'], $number)];
    }

    private function opAllocate(array $op): array
    {
        return ['parts' => Allocation::split($op['total'], $op['weights'])];
    }

    /** Several operations in the caller's own transaction, which then commits or rolls back. */
    private function opTransaction(array $op): array
    {
        $db = DB::connection();
        $db->beginTransaction();
        if (isset($op['isolation']) && $db->getDriverName() === 'pgsql') {
            $db->statement('set transaction isolation level '.$op['isolation']);
        }
        $results = array_map($this->run(...), $op['ops']);
        if ($op['rollback'] ?? false) {
            $db->rollBack();

            return ['ops' => $results, 'end' => 'rolled back'];
        }
        try {
            $db->commit();
        } catch (PDOException $e) {
            $db->rollBack();

            return ['ops' => $results, 'end' => self::error($e)];
        }

        return ['ops' => $results, 'end' => 'committed'];
    }

    /** SQL that goes around the package and its guards, to plant what verify() must find. {alias} stands for an id. */
    private function opRaw(array $op): array
    {
        $sql = preg_replace_callback('/\{([^{}]+)\}/', fn ($m) => $this->names->id($m[1]) ?? throw new Skipped($m[1]), $op['sql']);
        [$off, $on] = DB::connection()->getDriverName() === 'pgsql'
            ? ["SET session_replication_role = 'replica'", "SET session_replication_role = 'origin'"] : ['PRAGMA foreign_keys = off', 'PRAGMA foreign_keys = on'];
        DB::unprepared($off);
        try {
            $rows = DB::affectingStatement($sql);
        } finally {
            DB::unprepared($on);
        }
        foreach ($op['renames'] ?? [] as $alias => $id) {
            $this->entries[$alias] = $id;
            $this->names->set($id, $alias);
        }

        return ['rows' => $rows];
    }

    /** SQLite only: the connection option a posting insists on. */
    private function opForeignKeys(array $op): array
    {
        if (DB::connection()->getDriverName() === 'sqlite') {
            DB::unprepared('PRAGMA foreign_keys = '.($op['on'] ? 'on' : 'off'));
        }

        return ['done' => true];
    }

    // ---- Periods ---------------------------------------------------------

    private function opPreparePeriods(array $op): array
    {
        $this->accounting->preparePeriods($this->ledger($op), $op['from'], $op['to']);

        return ['done' => true];
    }

    private function opSoftClose(array $op): array
    {
        return $this->period($this->accounting->softClosePeriod($this->ledger($op), $op['key'], Ref::make($op['actor'] ?? null)));
    }

    private function opReopen(array $op): array
    {
        return $this->period($this->accounting->reopenPeriod($this->ledger($op), $op['key'], Ref::make($op['actor'] ?? null)));
    }

    private function opHardClose(array $op): array
    {
        return $this->period($this->accounting->hardClosePeriod($this->ledger($op), $op['key'], Ref::make($op['actor'] ?? null)));
    }

    private function opPeriodKey(array $op): array
    {
        return ['key' => $this->accounting->periodKey($this->ledger($op), $op['date'])];
    }

    /** The callback: "values" gives an account's result as it is ("1150/USDT": 700), "rates" the rest as units * numerator / denominator, cut towards zero. */
    private function opRevalue(array $op): array
    {
        $entry = $this->accounting->revalue($this->ledger($op), $op['date'], function (Account $account, string $currency, int $units) use ($op): int {
            [$numerator, $denominator] = $op['rates'][$currency] ?? [0, 1];

            return $op['values']["{$account->code}/{$currency}"]
                ?? BigInteger::of($units)->multipliedBy($numerator)->dividedBy($denominator, RoundingMode::Down)->toInt();
        }, Ref::make($op['actor'] ?? null));

        return $this->entry($op, $entry);
    }

    private function opYearEndClose(array $op): array
    {
        return $this->entry($op, $this->accounting->postYearEndClose($this->ledger($op), $op['year'], $op['retained'], Ref::make($op['actor'] ?? null)));
    }

    // ---- Reading ---------------------------------------------------------

    private function opBalance(array $op): array
    {
        return ['balance' => self::balance($this->accounting->balance($this->ledger($op)->account($op['account']), $op['as_of'] ?? null, Ref::make($op['party'] ?? null), $op['currency'] ?? null))];
    }

    private function opBalances(array $op): array
    {
        return ['balances' => array_map(self::balance(...), $this->accounting->balances($this->ledger($op)->account($op['account']), $op['as_of'] ?? null, Ref::make($op['party'] ?? null)))];
    }

    private function opBaseBalance(array $op): array
    {
        return ['base' => $this->accounting->baseBalance($this->ledger($op)->account($op['account']), $op['as_of'] ?? null, Ref::make($op['party'] ?? null))];
    }

    private function opTrialBalance(array $op): array
    {
        $trial = $this->accounting->trialBalance($this->ledger($op), $op['as_of'] ?? null);

        return ['rows' => array_map(self::row(...), $trial->rows), 'debit' => $trial->totalDebit(), 'credit' => $trial->totalCredit(), 'balanced' => $trial->isBalanced()];
    }

    private function opIncomeStatement(array $op): array
    {
        $income = $this->accounting->incomeStatement($this->ledger($op), $op['from'], $op['to']);

        return ['rows' => array_map(self::row(...), $income->rows), 'net_income' => $income->netIncome()];
    }

    private function opStatement(array $op): array
    {
        $lines = $this->accounting->statement($this->ledger($op)->account($op['account']), $op['from'], $op['to'], Ref::make($op['party'] ?? null), $op['currency'] ?? null, $op['detailed'] ?? false);

        return ['lines' => $lines->map(fn (StatementLine $l) => [
            $l->date->toDateString(), $l->entryId, $l->number, $l->description, $l->counterAccounts, $l->memo, $l->debit, $l->credit, $l->balance, $l->currency,
        ])->values()->all()];
    }

    /** Breaches of one check are sorted: most checks read their rows in no stated order. */
    private function opVerify(array $op): array
    {
        $report = $this->accounting->verify(isset($op['ledger']) ? [$this->ledger($op)] : null);
        $breaches = [];
        foreach ($report->breaches as $b) {
            $message = preg_replace_callback('/\btransfer (\d+)\b/', fn ($m) => 'transfer '.($this->names->transfer((int) $m[1]) ?? $m[1]), $b->message);
            $message = preg_replace(['/^check failed: SQLSTATE.*\binteger overflow\b.*/s', '/^check failed: SQLSTATE.*/s'], ['check failed: (integer overflow)', 'check failed: (database)'], $message);
            $context = isset($b->context['transfer_id']) ? ['transfer_id' => $this->names->transfer($b->context['transfer_id'])] + $b->context : $b->context;
            $breaches[] = $this->names->replace(['ledger' => $b->ledgerId, 'check' => $b->invariant, 'severity' => $b->severity->value, 'message' => $message, 'context' => $context]);
        }
        if ($op['summary'] ?? false) {
            // Which ones a check lists out of too many is not stated.
            $counts = array_count_values(array_map(fn (array $b) => "{$b['check']} {$b['severity']}: ".($b['context']['truncated'] ?? false ? $b['message'] : 'listed'), $breaches));
            ksort($counts);

            return ['exit' => $report->worst()?->exitCode() ?? 0, 'counts' => $counts];
        }
        $order = array_flip(array_values(array_unique(array_map(fn ($b) => $b['ledger'].$b['check'], $breaches))));
        usort($breaches, fn ($a, $b) => [$order[$a['ledger'].$a['check']], $a['message']] <=> [$order[$b['ledger'].$b['check']], $b['message']]);

        return ['exit' => $report->worst()?->exitCode() ?? 0, 'breaches' => $breaches];
    }

    // ---- Helpers ---------------------------------------------------------

    private function ledger(array $op): Ledger
    {
        $id = $this->ledgers[$op['ledger']] ?? throw new Skipped($op['ledger']);

        return self::$models[$id] = Ledger::query()->find($id) ?? self::$models[$id] ?? throw new NeverRead('a ledger that this program never read');
    }

    private function draft(array $op): EntryDraft
    {
        $draft = EntryDraft::forRef($op['source'][0], $op['source'][1], $op['purpose'], $op['date'], $op['description']);
        foreach ($op['lines'] as $l) {
            if (isset($l['gain'])) {
                $draft->exchangeGain($l['gain'], $l['base']);
            } elseif (isset($l['loss'])) {
                $draft->exchangeLoss($l['loss'], $l['base']);
            } else {
                $code = $l['up'] ?? $l['down'];
                $account = isset($l['of']) ? $this->ledger(['ledger' => $l['of']])->account($code) : $code;
                $draft->{isset($l['up']) ? 'increase' : 'decrease'}($account, $l['amount'], Ref::make($l['party'] ?? null), $l['currency'] ?? null, $l['base'] ?? null, $l['memo'] ?? null);
            }
        }
        if ($op['adjusting'] ?? false) {
            $draft->asAdjustingEntry();
        }
        if (isset($op['actor'])) {
            $draft->by(Ref::make($op['actor']));
        }

        return isset($op['meta']) ? $draft->meta($op['meta']) : $draft;
    }

    private function entry(array $op, ?Entry $entry): array
    {
        if ($entry === null) {
            return ['entry' => null];
        }
        if (isset($op['as'])) {
            $this->entries[$op['as']] = $entry->id;
            $this->names->set($entry->id, $op['as']);
        }

        return ['entry' => $entry->id, 'created' => $entry->wasRecentlyCreated, 'number' => $entry->number, 'date' => $entry->entry_date->toDateString(), 'description' => $entry->description];
    }

    private function period(Period $period): array
    {
        return ['period' => $period->key, 'status' => $period->status->value, 'entries' => $period->entry_count];
    }

    private static function currency(Currency $c): array
    {
        return ['currency' => $c->code, 'decimals' => $c->decimals, 'name' => $c->name];
    }

    private static function balance(Balance $b): array
    {
        return [$b->currency, $b->amount, $b->baseAmount];
    }

    private static function row(TrialBalanceRow $r): array
    {
        return [$r->accountId, $r->code, $r->name, $r->type->value, $r->net, $r->contra, $r->parentId, $r->balance()];
    }

    private static function party(?string $type, ?string $id): ?array
    {
        return $id === null ? null : [$type, $id];
    }
}

/** An operation that names a ledger or entry that an earlier refusal left out. */
final class Skipped extends RuntimeException
{
}

/** A record that another program wrote and removed before this one could read it: there is no model to call with. */
final class NeverRead extends RuntimeException
{
}
