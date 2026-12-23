<?php

declare(strict_types=1);

namespace Compat;

use Brick\Math\BigInteger;
use Brick\Math\RoundingMode;
use Carbon\CarbonImmutable;
use Jd1378\Accounting\Models\Ledger;
use Jd1378\Accounting\Models\Period;
use Random\Engine\Mt19937;
use Random\Randomizer;
use Throwable;

/**
 * Random but meaningful scenarios. It runs the PHP package while it writes
 * one, so an operation can follow the real state: pay out what a wallet
 * holds, relieve a holding at its carrying value, close the next period.
 * About a quarter of the operations are wrong on purpose.
 */
final class Generator
{
    private const TEXTS = [
        'Invoice 12/2026', 'O\'Brien "quoted" \\ back', 'فاکتور شمارهٔ ۱۲', 'emoji 😀 👩‍👩‍👧', "tab\tand\nnewline", "line\u{2028}sep\u{2029}", '<a href=\'x\'>&amp;</a>', "ctl \u{1}\u{1f}\u{7f}",
        "\u{a0}no-break space\u{a0}", 'می‌روم', '𝒳 math', "e\u{301} combining", '  padded  ', "\u{3000}wide space\u{3000}", 'percent %s %d', '0', "\u{feff}bom", "\u{b}vertical\u{b}", "\u{c}form feed\u{c}", 'Rent',
    ];

    private const TIMEZONES = ['UTC', 'UTC', 'Asia/Tehran', 'America/Toronto', 'Pacific/Kiritimati', 'Pacific/Pago_Pago', 'Asia/Kathmandu'];

    private readonly Randomizer $random;

    private readonly Runner $runner;

    private CarbonImmutable $now;

    /** @var list<array<string, mixed>> */
    private array $ops = [];

    /** @var array<string, array<string, mixed>> alias => what it was made with, "codes" by role and "rates" by currency */
    private array $books = [];

    /** @var list<array<string, mixed>> posts that were written */
    private array $posted = [];

    /** @var list<array<string, mixed>> hold placements that were written */
    private array $holds = [];

    /** @var array<string, list<string>> ledger => entries */
    private array $entries = [];

    private int $serial = 0;

    /** @var array<string, mixed> */
    private array $config;

    public function __construct(private readonly int $seed)
    {
        $this->random = new Randomizer(new Mt19937($seed));
        $this->runner = new Runner();
    }

    /** @return array{name: string, config: array<string, mixed>, ops: list<array<string, mixed>>} */
    public function scenario(int $length): array
    {
        $this->now = CarbonImmutable::parse('2025-01-10 08:00:00.000001', 'UTC')->addDays($this->int(0, 500))->addSeconds($this->int(0, 86_400));
        $this->config = array_filter([
            'numbering' => $this->chance(40),
            'series' => $this->pick(['JE', 'JE', 'سند', 'A/1']),
            'sequential_close' => $this->chance(85),
            'allow_early_close' => $this->chance(15),
            'max_future_days' => $this->pick([31, 31, 31, 0, 400, null]),
            'max_line_amount' => $this->pick([100_000_000_000_000, 100_000_000_000_000, 5_000_000, null]),
            'exchange_account' => $this->pick([null, null, '7900']),
        ], fn ($v) => $v !== null) + ['max_future_days' => null, 'max_line_amount' => null];
        $this->runner->configure($this->config);

        foreach (['USD' => 2, 'EUR' => 2, 'USDT' => 6, 'IRR' => 0, 'BTC' => 8] as $code => $decimals) {
            $this->do(['op' => 'define_currency', 'code' => $code, 'decimals' => $decimals] + ($this->chance(30) ? ['name' => $this->text()] : []));
        }
        for ($i = 1, $n = $this->int(1, 2); $i <= $n; $i++) {
            $this->openLedger("L{$i}");
        }
        while (count($this->ops) < $length) {
            $this->tick();
            $op = $this->operation();
            if ($op !== null) {
                $this->do($op);
            }
        }
        foreach (array_keys($this->books) as $l) {
            array_map($this->do(...), $this->inspection($l));
        }
        if ($this->chance(15)) {
            $l = $this->ledger();
            $after = [$this->entry($l), $this->close($l), $this->read($l), $this->reversal($l)];
            foreach (array_filter([['op' => 'purge', 'ledger' => $l], ...$after, ['op' => 'purge', 'ledger' => $l], ['op' => 'verify', 'ledger' => $l], ['op' => 'verify']]) as $op) {
                $this->do($op);
            }
        }

        return ['name' => "seed-{$this->seed}", 'config' => $this->config, 'ops' => $this->ops];
    }

    // ---- Running ---------------------------------------------------------

    /** @param  array<string, mixed>  $op */
    private function do(array $op): void
    {
        $op = ['op' => $op['op'], 'at' => $this->now->format('Y-m-d\TH:i:s.u\Z')] + $op;
        $result = $this->runner->run($op);
        $this->ops[] = $op;
        $this->observe($op, $result);
    }

    private function observe(array $op, array $result): void
    {
        if ($op['op'] === 'transaction' && ! ($op['rollback'] ?? false)) {
            array_map($this->observe(...), $op['ops'], $result['ops']);
        }
        if (! isset($result['entry'])) {
            return;
        }
        if ($result['created']) {
            $this->entries[$op['ledger']][] = $op['as'];
        }
        if ($op['op'] === 'post' && $result['created']) {
            $this->posted[] = $op;
        } elseif ($op['op'] === 'hold_place' && $result['created']) {
            $this->holds[] = $op;
        }
    }

    private function tick(): void
    {
        $this->now = match (true) {
            $this->chance(70) => $this->now->addMicroseconds($this->int(1, 7_200_000_000)),
            $this->chance(70) => $this->now->addMinutes($this->int(1_000, 5_000)),
            default => $this->now->addMinutes($this->int(5_000, 50_000)),
        };
    }

    private function operation(): ?array
    {
        $l = $this->ledger();

        return match ($this->weighted([
            'post' => 34, 'wrong' => 13, 'again' => 6, 'preview' => 3, 'reverse' => 6, 'hold' => 9, 'close' => 11, 'revalue' => 4,
            'number' => 2, 'together' => 3, 'account' => 4, 'settings' => 2, 'currency' => 1, 'chart' => 1, 'prepare' => 1, 'read' => 6, 'allocate' => 1, 'configure' => 1,
        ])) {
            'post' => $this->entry($l),
            'wrong' => $this->wrong($this->entry($l)),
            'again' => $this->again(),
            'preview' => $this->preview($this->chance(70) ? $this->entry($l) : $this->wrong($this->entry($l))),
            'reverse' => $this->reversal($l),
            'hold' => $this->hold($l),
            'close' => $this->close($l),
            'revalue' => $this->revaluation($l),
            'number' => $this->number($l),
            'together' => ['op' => 'transaction', 'rollback' => $this->chance(35), 'ops' => array_values(array_filter([
                $this->entry($l), $this->chance(50) ? $this->numberOp($l) : $this->entry($l), $this->chance(50) ? $this->hold($l) : $this->wrong($this->entry($l)), $this->chance(30) ? $this->reversal($l) : null,
            ]))],
            'account' => $this->accountChange($l),
            'settings' => $this->settingsChange($l),
            'currency' => $this->currencyChange(),
            'chart' => $this->chartAgain($l),
            'prepare' => ['op' => 'prepare_periods', 'ledger' => $l, 'from' => $this->day($l), 'to' => $this->today($l)->addDays($this->pick([0, 40, 100, 4_000, -400]))->toDateString()],
            'read' => $this->read($l),
            'allocate' => ['op' => 'allocate', 'total' => $this->int(-100_000, 100_000), 'weights' => array_map(fn () => $this->int(0, 9), range(1, $this->int(1, 7)))],
            'configure' => ['op' => 'configure', 'set' => $this->pick([['numbering' => $this->chance(50)], ['series' => $this->pick(['JE', 'GL'])], ['sequential_close' => $this->chance(50)], ['max_future_days' => 31]])],
        };
    }

    // ---- Setup -----------------------------------------------------------

    private function openLedger(string $l): void
    {
        $base = $this->pick(['USD', 'USD', 'EUR', 'IRR']);
        $calendar = $this->pick(['monthly', 'monthly', 'jalali']);
        $foreign = array_values(array_diff(['USD', 'EUR', 'USDT', 'IRR', 'BTC'], [$base]));
        $odd = $this->chance(20) ? $this->pick(['/', ' ', '"', 'ح', '😀']) : '';
        $codes = [];
        foreach (['assets' => '1000', 'cash' => '1100', 'bank' => '1110', 'wallet' => '1150', 'receivables' => '1200', 'foreign_receivables' => '1260', 'mixed' => '1300', 'petty' => '1400', 'depreciation' => '1900',
            'liabilities' => '2000', 'tax' => '2300', 'accrued' => '2100', 'users' => '2140', 'foreign_users' => '2150', 'held' => '2160', 'foreign_held' => '2170',
            'capital' => '3000', 'drawings' => '3100', 'retained' => '3900', 'sales' => '4000', 'returns' => '4100', 'rent' => '5000', 'fees' => '5100', 'exchange' => '7900'] as $role => $code) {
            $codes[$role] = $role === 'exchange' ? $code : $code.$odd;
        }
        $rates = [];
        foreach ($foreign as $c) {
            $rates[$c] = [$this->int(1, 400), $this->pick([100, 250, 1_000])];
        }
        $exchange = $this->chance(85);
        $starts = $this->now->subDays($this->int(0, 420));
        $starts = $this->chance(70) ? $starts->startOfMonth() : $starts;
        $this->books[$l] = ['base' => $base, 'codes' => $codes, 'rates' => $rates, 'coin' => $foreign[0], 'money' => $foreign[1], 'exchange' => $exchange];
        $this->do(['op' => 'create_ledger', 'as' => $l, 'name' => $this->text(), 'base' => $base, 'starts_on' => $starts->toDateString(), 'timezone' => $this->pick(self::TIMEZONES)]
            + ($this->chance(50) ? ['owner' => $this->party()] : []) + ($calendar === 'jalali' || $this->chance(50) ? ['calendar' => $calendar] : [])
            + ($this->chance(50) ? ['fiscal_year_start_month' => $this->pick([1, 4, 7, 12])] : []) + ($exchange ? ['exchange_account' => $codes['exchange']] : []));
        $this->books[$l]['chart'] = $this->chart($l);
        $this->do(['op' => 'seed_chart', 'ledger' => $l, 'chart' => $this->books[$l]['chart']]);
    }

    private function chart(string $l): array
    {
        ['codes' => $c, 'coin' => $coin, 'money' => $money] = $this->books[$l];
        $row = fn (string $role, string $type, array $more = []) => ['code' => $c[$role], 'name' => ucfirst(str_replace('_', ' ', $role)), 'type' => $type] + $more;
        $wallets = ['parties' => 'required', 'never_negative' => true];
        $held = ['parties' => $this->pick(['required', 'optional'])];

        return [
            $row('assets', 'asset', ['postable' => false]),
            $row('cash', 'asset', ['parent' => $c['assets']]),
            $row('bank', 'asset', ['parent' => $c['assets'], 'fixed_currency' => $money, 'revaluable' => $this->chance(80)]),
            $row('wallet', 'asset', ['fixed_currency' => $coin, 'revaluable' => $this->chance(60)]),
            $row('receivables', 'asset', ['parent' => $c['assets'], 'parties' => 'required']),
            $row('foreign_receivables', 'asset', ['fixed_currency' => $money, 'parties' => 'required', 'revaluable' => $this->chance(70)]),
            $row('mixed', 'asset', ['parties' => 'optional', 'revaluable' => $this->chance(50)]),
            $row('petty', 'asset', ['never_negative' => true]),
            $row('depreciation', 'asset', ['contra' => true]),
            $row('liabilities', 'liability', ['postable' => false]),
            $row('tax', 'liability', ['parent' => $c['liabilities']]),
            $row('accrued', 'liability', ['parent' => $c['liabilities']]),
            $row('users', 'liability', $wallets),
            $row('foreign_users', 'liability', $wallets + ['fixed_currency' => $coin, 'revaluable' => $this->chance(60)]),
            $row('held', 'liability', $held),
            $row('foreign_held', 'liability', $held + ['revaluable' => $this->chance(60)]),
            $row('capital', 'equity'), $row('drawings', 'equity', ['contra' => true]), $row('retained', 'equity'),
            $row('sales', 'revenue', ['parties' => 'optional']), $row('returns', 'revenue', ['contra' => true]),
            $row('rent', 'expense'), $row('fees', 'expense', ['parties' => 'optional']),
            $row('exchange', $this->pick(['revenue', 'revenue', 'expense'])),
        ];
    }

    private function chartAgain(string $l): array
    {
        $chart = $this->books[$l]['chart'];
        $i = $this->int(0, count($chart) - 1);
        $chart[$i] = match ($this->int(0, 9)) {
            0 => ['type' => $this->pick(['asset', 'income'])] + $chart[$i],
            1 => ['parties' => $this->pick(['optional', 'some'])] + $chart[$i],
            2 => ['fixed_currency' => $this->pick(['USD', 'XXX', 'usd'])] + $chart[$i],
            3 => ['code' => str_repeat('9', $this->pick([32, 33]))] + $chart[$i],
            4 => ['code' => "7{$this->serial}", 'parent' => $this->pick([$chart[0]['code'], $chart[1]['code'], 'none'])] + $chart[$i],
            5 => ['code' => $chart[0]['code']] + $chart[$i],
            6 => ['code' => '8800', 'type' => 'revenue', 'revaluable' => true] + $chart[$i],
            7 => ['name' => str_repeat('ن', $this->pick([255, 256])), 'code' => "6{$this->serial}"] + $chart[$i],
            default => ['name' => 'Another name'] + $chart[$i],
        };

        return ['op' => 'seed_chart', 'ledger' => $l, 'chart' => $chart];
    }

    // ---- Entries ---------------------------------------------------------

    private function entry(string $l): array
    {
        $b = $this->books[$l];
        $n = $this->amount();
        $party = $this->party();
        [$coin, $money] = [$b['coin'], $b['money']];
        $adjusting = false;
        $lines = match ($this->weighted(['sale' => 6, 'credit' => 4, 'receive' => 3, 'expense' => 4, 'accrual' => 2, 'return' => 1, 'depreciation' => 1, 'capital' => 1, 'drawings' => 1, 'user_in' => 4, 'user_out' => 4,
            'coin_in' => 5, 'coin_out' => 3, 'buy' => 3, 'sell' => 3, 'foreign_invoice' => 3, 'foreign_payment' => 3, 'between_parties' => 1, 'petty' => 2, 'long' => 2, 'swap' => 2, 'split' => 1])) {
            'sale' => [$this->up($l, 'cash', $n), $this->up($l, 'sales', $n, $this->chance(30) ? $party : null)],
            'credit' => [$this->up($l, 'receivables', $n + intdiv($n, 10), $party), $this->up($l, 'sales', $n), ...($n >= 10 ? [$this->up($l, 'tax', intdiv($n, 10))] : [])],
            'receive' => [$this->up($l, 'cash', $n), $this->down($l, 'receivables', $n, $party)],
            'expense' => [$this->up($l, 'rent', $n), $this->down($l, 'cash', $n)],
            'accrual' => [$this->up($l, 'rent', $n), $this->up($l, 'accrued', $n), $adjusting = true],
            'return' => [$this->up($l, 'returns', $n), $this->down($l, 'cash', $n)],
            'depreciation' => [$this->up($l, 'rent', $n), $this->up($l, 'depreciation', $n), $adjusting = $this->chance(50)],
            'capital' => [$this->up($l, 'cash', $n), $this->up($l, 'capital', $n)],
            'drawings' => [$this->up($l, 'drawings', $n), $this->down($l, 'cash', $n)],
            'user_in' => [$this->up($l, 'cash', $n), $this->up($l, 'users', $n, $party)],
            'user_out' => (function () use ($l) {
                [$party, $held] = $this->holder($l, 'users', $this->books[$l]['base']);
                $n = $this->share($held);

                return [$this->down($l, 'users', $n, $party), $this->down($l, 'cash', $n)];
            })(),
            'coin_in' => [$this->up($l, 'wallet', $n, null, $coin, $v = $this->value($l, $coin, $n)), $this->up($l, 'foreign_users', $n, $party, $coin, max(0, $v + $this->pick([0, 0, 0, 1, -1, 2])))],
            'coin_out' => (function () use ($l, $coin) {
                [$party, $held, $carried] = $this->holder($l, 'foreign_users', $coin);
                $n = $this->share($held);
                $value = $held > 0 && $n <= $held ? self::part($carried, $n, $held) : $this->value($l, $coin, $n);
                $paid = $this->pick([$value, $this->value($l, $coin, $n)]);

                return [$this->down($l, 'foreign_users', $n, $party, $coin, $value), $this->down($l, 'wallet', $n, null, $coin, $paid), ...$this->result($coin, $value - $paid)];
            })(),
            'buy' => [$this->up($l, 'wallet', $n, null, $coin, $v = max(1, $this->value($l, $coin, $n))), $this->down($l, 'cash', $v)],
            'sell' => (function () use ($l, $coin) {
                [$held, $carried] = $this->holding($l, 'wallet', null, $coin);
                $n = $this->share($held);
                $out = $held > 0 && $n <= $held ? self::part($carried, $n, $held) : $this->value($l, $coin, $n);
                $in = max(1, $this->value($l, $coin, $n));

                return [$this->down($l, 'wallet', $n, null, $coin, $out), $this->up($l, 'cash', $in), ...$this->result($coin, $in - $out)];
            })(),
            'foreign_invoice' => [$this->up($l, 'foreign_receivables', $n, $party, $money, $v = max(1, $this->value($l, $money, $n))), $this->up($l, 'sales', $v)],
            'foreign_payment' => (function () use ($l, $money) {
                [$party, $held, $carried] = $this->holder($l, 'foreign_receivables', $money);
                $n = $held > 0 && $this->chance(60) ? $held : $this->share($held);
                $out = $n === $held ? abs($carried) : $this->value($l, $money, $n);
                $in = $this->value($l, $money, $n);

                return [$this->up($l, 'bank', $n, null, $money, $in), $this->down($l, 'foreign_receivables', $n, $party, $money, $out), ...$this->result($money, $in - $out)];
            })(),
            'between_parties' => [$this->up($l, 'receivables', $n, ['customer', '1']), $this->down($l, 'receivables', $n, ['customer', '2'])],
            'petty' => (function () use ($l, $n) {
                [$held] = $this->holding($l, 'petty', null, $this->books[$l]['base']);

                return $held === 0 || $this->chance(40) ? [$this->up($l, 'petty', $n), $this->down($l, 'cash', $n)]
                    : [$this->down($l, 'petty', $n = $this->share($held)), $this->up($l, 'fees', $n)];
            })(),
            'long' => $this->long($l),
            'swap' => [$this->up($l, 'mixed', $n, $this->chance(50) ? $party : null, $money, $v = max(2, $this->value($l, $money, $n))), $this->down($l, 'wallet', $m = $this->amount(), null, $coin, $v + $this->pick([0, 0, 1, -1, 3]))],
            'split' => $this->split($l),
        };
        if (is_bool(end($lines))) {
            array_pop($lines);
        }

        return $this->post($l, $lines, $adjusting);
    }

    /** @param  list<array<string, mixed>>  $lines */
    private function post(string $l, array $lines, bool $adjusting = false): array
    {
        $n = ++$this->serial;
        $id = $this->chance(15) ? "{$n} ".$this->text() : (string) $n;

        return ['op' => 'post', 'ledger' => $l, 'as' => "e{$n}", 'source' => [$this->pick(['invoice', 'payment', 'App\\Models\\Order', 'خرید']), $id], 'purpose' => $this->pick(['issue', 'receive', 'cogs/1', 'ثبت']),
            'date' => $this->day($l), 'description' => $this->text(), 'lines' => $lines]
            + ($adjusting || $this->chance(4) ? ['adjusting' => true] : []) + ($this->chance(25) ? ['actor' => $this->party()] : [])
            + ($this->chance(20) ? ['meta' => $this->pick([['a/b' => $this->text(), 'n' => 7], ['کلید' => [1, null, true, ['x' => 1.5]]], ['list' => []], []])] : []);
    }

    /** Many lines on accounts of the base currency, balanced by the last one. */
    private function long(string $l): array
    {
        $net = 0;
        $lines = [];
        foreach ($this->random->pickArrayKeys(['cash' => 1, 'capital' => -1, 'accrued' => -1, 'tax' => -1, 'rent' => 1, 'returns' => 1, 'depreciation' => -1, 'drawings' => 1], $this->int(3, 7)) as $role) {
            $debit = in_array($role, ['cash', 'rent', 'returns', 'drawings'], true);
            for ($i = $this->int(1, 3); $i > 0; $i--) {
                $lines[] = $this->up($l, $role, $n = $this->amount());
                $net += $debit ? $n : -$n;
            }
        }
        $lines[] = $net >= 0 ? $this->up($l, 'sales', max(1, $net)) : $this->up($l, 'fees', -$net);

        return $lines;
    }

    /** One base amount over several foreign lines, off by up to the tolerance or just beyond it. */
    private function split(string $l): array
    {
        $coin = $this->books[$l]['coin'];
        $weights = [$this->amount(), $this->amount(), $this->amount()];
        $total = array_sum($weights);
        $value = max(3, $this->value($l, $coin, $total));
        $lines = [$this->up($l, 'wallet', $total, null, $coin, $value)];
        foreach ($weights as $i => $w) {
            $lines[] = $this->up($l, 'foreign_users', $w, ['user', (string) $i], $coin, self::part($value, $w, $total) + $this->pick([0, 0, 0, 1]));
        }

        return $lines;
    }

    /** @return list<array<string, mixed>> */
    private function result(string $currency, int $gain): array
    {
        $gain += $this->chance(8) ? $this->pick([1, -1, 10]) : 0;

        return $gain === 0 ? [] : [$gain > 0 ? ['gain' => $currency, 'base' => $gain] : ['loss' => $currency, 'base' => -$gain]];
    }

    private function wrong(array $op): array
    {
        $l = $op['ledger'];
        $b = $this->books[$l];
        $c = $b['codes'];
        $long = fn (int $n) => str_repeat($this->pick(['x', 'ژ', '😀']), $n);
        $i = $this->int(0, count($op['lines']) - 1);
        $set = function (array $values) use (&$op, $i): void {
            if (isset($op['lines'][$i]['amount'])) {
                $op['lines'][$i] = $values + $op['lines'][$i];
            } else {
                $op['lines'][0] = $values + $op['lines'][0];
            }
        };
        // Not PHP_INT_MAX: every later read of the ledger would overflow (Handwritten.php has that).
        $big = 90_000_000_000_000_000;
        match ($this->int(0, 45)) {
            0, 1, 2 => $set(['amount' => $this->amount()]),
            3 => $op['lines'] = [$op['lines'][0]],
            4 => $op['lines'] = [],
            5, 6 => $op['lines'][$i] = $this->renamed($op['lines'][$i], $this->pick(['9999', $c['assets'], $c['exchange'], '', "1100\0", str_repeat('1', 40)])),
            7 => $set(['party' => null]),
            8 => $op['lines'][] = $this->up($l, 'cash', 5, $this->party()),
            9 => $set(['currency' => $this->pick(['XXX', 'usd', 'U', 'ABCDEFGHIJK', "US\0"]), 'base' => 5]),
            10 => $set(['currency' => $b['money'], 'base' => null]),
            11 => $set(['currency' => $b['coin'], 'base' => 7]),
            12 => $set(['base' => $this->amount()]),
            13, 14 => array_push($op['lines'], $this->up($l, 'accrued', 9), $this->down($l, 'accrued', 4), $this->down($l, 'tax', 5)),
            15 => $op['date'] = $this->today($l)->addDays($this->pick([32, 400, 8_000]))->toDateString(),
            16 => $op['date'] = $this->today($l)->subDays($this->pick([500, 900, 700_000]))->toDateString(),
            17 => $op['date'] = $this->pick(['2026-02-30', '2026-2-3', '', '0000-01-01', '2026-01-01 10:00', '۲۰۲۶-۰۱-۰۱', "2026-01-01\n"]),
            18 => $op['description'] = $this->pick(['', '   ', " \u{a0}", $long(500), $long(501), " {$long(500)} ", "a\0b"]),
            19 => $set(['memo' => $this->pick([$long(500), $long(501), "a\0b"])]),
            20 => $set(['amount' => $this->pick([0, -5, PHP_INT_MIN])]),
            21 => $set(['base' => $this->pick([-1, PHP_INT_MIN])]),
            22, 23 => $op['lines'] = [$this->up($l, 'cash', $n = $this->pick([$big, 100_000_000_000_001, 5_000_001])), $this->up($l, 'sales', $n)],
            24 => $op['lines'] = [$this->up($l, 'cash', $big), $this->up($l, 'rent', $big), $this->up($l, 'sales', $big), $this->up($l, 'capital', $big)],
            25 => $op['purpose'] = $this->pick(['hold', 'hold_end', '', $long(64), $long(65), "p\0"]),
            26 => $op['source'][0] = $this->pick(['accounting_entry', 'accounting_fiscal_year', 'accounting_revaluation', '', $long(100), $long(101)]),
            27 => $op['source'][1] = $this->pick(['', $long(128), $long(129), "1\0"]),
            28, 29 => $op['lines'][] = $this->up($l, 'receivables', 5, $this->pick([['a:b', '1'], ['user', ''], ['user', ''], ['user', $long(64)], ['user', $long(65)], [$long(101), '1'], ['user', "1\0"]])),
            30 => $op['lines'][] = [$this->pick(['gain', 'loss']) => $this->pick([$b['base'], $b['coin'], 'XXX', 'x']), 'base' => $this->pick([0, -3, 4])],
            31, 32 => $op['actor'] = $this->pick([['user', ''], [$long(101), '1'], ['user', $long(65)], ['a:b', '1']]),
            33 => $op['lines'][$i]['of'] = $this->pick(array_keys($this->books)),
            34 => $op['lines'] = [$this->up($l, 'wallet', 10, null, $b['coin'], 100), $this->up($l, 'foreign_users', 10, ['user', '1'], $b['coin'], $this->pick([97, 98, 99, 101, 102, 103]))],
            35 => $op['lines'] = [$this->up($l, 'wallet', 10, null, $b['coin'], 0), $this->down($l, 'cash', 1), $this->up($l, 'rent', 1), $this->down($l, 'mixed', 10, null, $b['coin'], 0)],
            36 => $op['lines'] = [$this->up($l, 'wallet', 10, null, $b['coin'], 5), $this->up($l, 'bank', 7, null, $b['money'], 6), $this->down($l, 'cash', $this->pick([9, 10, 11, 12, 13, 14]))],
            37 => $op['lines'] = [$this->down($l, 'users', $this->pick([1, 1_000_000_000]), $this->party()), $this->up($l, 'capital', 1), $this->down($l, 'cash', 1), $this->down($l, 'users', 1, $this->party())],
            38, 39 => $op['lines'] = [$this->down($l, 'users', $n = $this->pick([3_000_000, 99_999_999]), $this->party()), $this->down($l, 'cash', $n)],
            40 => $op['lines'] = [$this->up($l, 'wallet', 10, null, $b['coin'], 0), $this->up($l, 'mixed', 3, null, $b['money'], 7), $this->down($l, 'mixed', 5, ['user', '1'], $b['money'], 7)],
            41, 42 => $op['date'] = $this->closedDay($l) ?? $op['date'],
            43 => $op['lines'] = [$this->up($l, 'cash', 5), $this->up($l, 'cash', 6), $this->up($l, 'capital', 11), $this->down($l, 'rent', 1), $this->down($l, 'tax', 1)],
            44, 45 => $op['lines'] = [$this->up($l, 'bank', 100, null, $b['money'], 90), $this->down($l, 'foreign_receivables', 100, ['customer', '1'], $b['money'], 80), ['gain' => $b['money'], 'base' => $this->pick([10, 9, 11])], ...($this->chance(50) ? [['loss' => $b['money'], 'base' => 1]] : [])],
        };

        return $op;
    }

    private function renamed(array $line, string $code): array
    {
        foreach (['up', 'down'] as $way) {
            if (isset($line[$way])) {
                return [$way => $code] + $line;
            }
        }

        return $line;
    }

    /** The same key again: a retry with other texts, or other lines under it. */
    private function again(): ?array
    {
        if ($this->posted === []) {
            return null;
        }
        $op = $this->pick(array_slice($this->posted, -25));
        $op['as'] = 'e'.++$this->serial;
        $op['date'] = $this->chance(50) ? $this->day($op['ledger']) : $op['date'];
        $op['description'] = $this->text();
        $op['lines'] = $this->random->shuffleArray($op['lines']);
        unset($op['at'], $op['meta']);
        match ($this->int(0, 6)) {
            0 => isset($op['lines'][0]['amount']) ? $op['lines'][0]['amount']++ : $op['lines'][0]['base']++,
            1 => $op['adjusting'] = ! ($op['adjusting'] ?? false),
            2 => $op['purpose'] .= '-2',
            3 => $op['lines'][0]['memo'] = 'another memo',
            default => null,
        };

        return $op;
    }

    private function preview(array $op): array
    {
        unset($op['as']);

        return ['op' => 'preview'] + $op;
    }

    private function reversal(string $l): ?array
    {
        $entries = $this->entries[$l] ?? [];
        if ($entries === []) {
            return null;
        }
        $entry = $this->pick($this->chance(70) ? array_slice($entries, -8) : $entries);
        $other = array_merge(...array_values($this->entries));

        return ['op' => 'reverse', 'ledger' => $l, 'as' => 'e'.++$this->serial, 'entry' => $this->chance(5) ? $this->pick($other) : $entry,
            'reason' => $this->chance(90) ? $this->text() : $this->pick(['', " \t", str_repeat('ژ', 460), str_repeat('ژ', 500), "a\0"])]
            + ($this->chance(30) ? ['date' => $this->chance(90) ? $this->day($l) : $this->pick(['2026-02-30', '2050-01-01', '2020-01-01'])] : []) + ($this->chance(30) ? ['actor' => $this->party()] : []);
    }

    // ---- Holds and numbers -----------------------------------------------

    private function hold(string $l): array
    {
        $open = array_values(array_filter($this->holds, fn (array $h) => $h['ledger'] === $l));
        $b = $this->books[$l];
        if ($open === [] || $this->chance(45)) {
            $foreign = $this->chance(60);
            $currency = $foreign ? $b['coin'] : $b['base'];
            [$party, $held, $carried] = $this->holder($l, $foreign ? 'foreign_users' : 'users', $currency);
            if ($held <= 0 && $this->chance(85)) {
                return $this->entry($l);
            }
            $n = $this->share($held);
            $op = ['op' => 'hold_place', 'ledger' => $l, 'as' => 'e'.++$this->serial, 'source' => ['withdrawal', (string) $this->serial], 'from' => $b['codes'][$foreign ? 'foreign_users' : 'users'],
                'held_in' => $b['codes'][$foreign ? 'foreign_held' : 'held'], 'amount' => $n, 'party' => $party]
                + ($foreign ? ['currency' => $currency, 'base' => $held > 0 && $n <= $held ? self::part($carried, $n, $held) : $this->value($l, $currency, $n)] : [])
                + ($this->chance(20) ? ['description' => $this->text()] : []) + ($this->chance(20) ? ['actor' => $this->party()] : []);

            return ! $this->chance(15) ? $op : match ($this->int(0, 8)) {
                0 => ['from' => $b['codes'][$this->pick(['accrued', 'cash', 'exchange'])]] + $op,
                1 => ['held_in' => $b['codes'][$this->pick(['tax', 'capital', 'liabilities'])]] + $op,
                2 => ['source' => $this->pick([['with:drawal', '1'], ['withdrawal', str_repeat('9', 65)], ['withdrawal', '']])] + $op,
                3 => ['from' => 'none'] + $op,
                4 => ['amount' => 0] + $op,
                5 => ['party' => null] + $op,
                6 => ['held_in' => $op['from']] + $op,
                default => $open === [] ? $op : $this->pick($open),
            };
        }
        $hold = $this->pick(array_slice($open, -6));
        $key = ['ledger' => $l, 'source' => $this->chance(95) ? $hold['source'] : ['withdrawal', 'none']];
        $as = ['as' => 'e'.++$this->serial] + ($this->chance(20) ? ['actor' => $this->party()] : []);
        $foreign = isset($hold['base']);

        return match ($this->weighted(['settle' => 45, 'release' => 25, 'status' => 12, 'place' => 10, 'post' => 4, 'archive' => 4])) {
            'settle' => ['op' => 'hold_settle', 'paid_from' => $b['codes'][$this->chance(95) ? ($foreign ? 'wallet' : 'cash') : 'tax']] + $key + $as
                + ($foreign ? $this->chance(95) ? ['paid_base' => $this->pick([$hold['base'], $this->value($l, $hold['currency'], $hold['amount'])])] : [] : ($this->chance(10) ? ['paid_base' => $this->pick([$hold['amount'], 1])] : [])),
            'release' => ['op' => 'hold_release'] + $key + $as,
            'status' => ['op' => 'hold_status'] + $key,
            'place' => array_diff_key($hold, ['at' => 1]),
            'post' => $this->post($l, [$this->up($l, $foreign ? 'foreign_held' : 'held', 5, $hold['source']), $this->up($l, 'cash', 5)]),
            'archive' => ['op' => 'update_account', 'ledger' => $l, 'account' => $hold[$this->pick(['from', 'held_in'])], 'set' => ['archived' => $this->chance(60)]],
        };
    }

    private function numberOp(string $l): array
    {
        return ['op' => 'next_number', 'ledger' => $l, 'series' => $this->chance(85) ? $this->pick(['INV', 'فاکتور', 'A/1']) : $this->pick(['JE', 'A-1', '', str_repeat('S', 33), "a\0"]), 'scope' => $this->chance(90) ? $this->pick(['2026', '']) : str_repeat('9', 33)];
    }

    private function number(string $l): array
    {
        return $this->chance(20) ? $this->numberOp($l) : ['op' => 'transaction', 'rollback' => $this->chance(30), 'ops' => [$this->numberOp($l), $this->numberOp($l)]];
    }

    // ---- Periods ---------------------------------------------------------

    private function close(string $l): ?array
    {
        $ledger = $this->model($l);
        $calendar = $ledger->calendar();
        $by = $this->chance(40) ? ['actor' => $this->chance(95) ? $this->party() : ['user', '']] : [];
        // The first period since the books start that is not closed, or not even soft-closed.
        $first = function (array $done) use ($ledger, $calendar): string {
            $status = Period::query()->where('ledger_id', $ledger->id)->toBase()->pluck('status', 'key');
            for ($key = $calendar->key($ledger->starts_on); in_array($status[$key] ?? 'open', $done, true); $key = $calendar->key($calendar->bounds($key)[1])) {
            }

            return $key;
        };
        $odd = fn (string $key) => $this->chance(88) ? $key : $this->pick([$calendar->key($this->today($l)), $calendar->key($this->today($l)->subMonths(3)), $calendar->key($this->today($l)->addMonths(2)), '2026-13', '2026', '', "2026-01\n", $calendar->key($ledger->starts_on->subMonths(2))]);
        $soft = $first(['closed', 'soft_closed']);
        $hard = $first(['closed']);
        $year = $calendar->fiscalYear($hard);
        // A year that is over and still has a result blocks its last close.
        $yearEnd = $calendar->fiscalYearBounds($year)[1]->toDateString() === $calendar->bounds($hard)[1]->toDateString();

        return match ($this->weighted(['soft' => 40, 'hard' => $yearEnd ? 15 : 35, 'reopen' => 10, 'year' => $yearEnd ? 40 : 8])) {
            'soft' => ['op' => 'soft_close', 'ledger' => $l, 'key' => $odd($soft)] + $by,
            'hard' => ['op' => 'hard_close', 'ledger' => $l, 'key' => $odd($hard)] + $by,
            'reopen' => ['op' => 'reopen', 'ledger' => $l, 'key' => $odd($this->pick([$soft, $hard]))] + $by,
            'year' => ['op' => 'year_end_close', 'ledger' => $l, 'as' => 'e'.++$this->serial,
                'year' => $this->chance(85) ? $year : $this->pick([$calendar->fiscalYear($calendar->key($this->today($l))), '2020', '26', '9999', '']),
                'retained' => $this->books[$l]['codes'][$this->chance(88) ? 'retained' : $this->pick(['capital', 'drawings', 'sales', 'users'])]] + $by,
        };
    }

    private function revaluation(string $l): array
    {
        $b = $this->books[$l];
        foreach ($this->books[$l]['rates'] as $c => [$n, $d]) {
            $this->books[$l]['rates'][$c] = [max(1, intdiv($n * $this->int(80, 125), 100)), $d];
        }
        $today = $this->today($l);
        $op = ['op' => 'revalue', 'ledger' => $l, 'as' => 'e'.++$this->serial, 'date' => $this->pick([$today, $today, $today->startOfMonth()->subDay(), $today->subDays($this->int(0, 60)), $today->addDay()])->toDateString(),
            'rates' => $this->books[$l]['rates']] + ($this->chance(30) ? ['actor' => $this->party()] : []);

        return $this->chance(90) ? $op : $op + ['values' => [$b['codes']['wallet']."/{$b['coin']}" => $this->pick([-7, 7, 90_000_000_000_000_000, -90_000_000_000_000_000])]];
    }

    // ---- Changes ---------------------------------------------------------

    private function accountChange(string $l): array
    {
        $c = $this->books[$l]['codes'];
        $op = ['op' => 'update_account', 'ledger' => $l, 'account' => $this->pick(array_values($c))];

        return match ($this->int(0, 12)) {
            0, 1 => $op + ['set' => ['name' => $this->chance(80) ? $this->text() : $this->pick([str_repeat('x', 256), "a\0"])]],
            2 => $op + ['set' => ['archived' => $this->chance(50)]],
            3 => $op + ['set' => ['parent' => $this->pick([$c['assets'], $c['liabilities'], $c['cash'], null])]],
            4 => ['account' => $c['assets']] + $op + ['set' => ['parent' => $c['assets']]],
            5 => $op + ['parent_of' => $this->pick(array_keys($this->books)), 'set' => ['parent' => $c['assets']]],
            6 => $op + ['set' => ['revaluable' => $this->chance(50)]],
            7 => $op + ['set' => ['never_negative' => $this->chance(70)]],
            8 => $op + ['set' => ['contra' => $this->chance(50)]],
            9 => $op + ['set' => ['is_postable' => $this->chance(50)]],
            10 => $op + ['set' => ['parties' => $this->pick(['none', 'optional', 'required'])]],
            11 => $op + ['set' => ['fixed_currency' => $this->pick([null, 'USD', 'EUR'])]],
            12 => $op + ['set' => ['meta' => ['cost centre' => $this->text()]]],
        };
    }

    private function settingsChange(string $l): array
    {
        $ledger = $this->model($l);
        $owner = fn () => ['owner' => $this->chance(70) ? $this->party() : null];

        return ['op' => 'update_ledger', 'ledger' => $l, 'set' => match ($this->int(0, 9)) {
            0 => ['name' => $this->text()],
            1 => ['timezone' => $this->pick(['UTC', 'Asia/Tehran', 'Mars/Base', ''])],
            2, 3 => ['starts_on' => $ledger->starts_on->addDays($this->pick([-400, -31, 20, 300]))->toDateString()],
            4 => ['calendar' => $this->pick(['monthly', 'jalali', 'lunar'])],
            5 => ['fiscal_year_start_month' => $this->pick([1, 7, 0, 13])],
            6 => ['exchange_account' => $this->books[$l]['codes'][$this->pick(['exchange', 'fees', 'cash'])]],
            7 => ['base_currency' => $this->pick(['USD', 'EUR'])],
            8 => $owner(),
            9 => $owner() + $this->pick([['name' => $this->text()], ['fiscal_year_start_month' => 7], ['timezone' => 'Asia/Tehran']]),
        }];
    }

    private function currencyChange(): array
    {
        return $this->pick([
            ['op' => 'define_currency', 'code' => 'USD', 'decimals' => $this->pick([2, 3])],
            ['op' => 'define_currency', 'code' => $this->pick(['usd', 'X', 'ABCDEFGHIJK', 'ABCDEFGHIJ', 'A1', 'ریال']), 'decimals' => 0],
            ['op' => 'define_currency', 'code' => 'GBP', 'decimals' => $this->pick([-1, 9, 8]), 'name' => $this->pick([$this->text(), str_repeat('x', 256), "a\0"])],
            ['op' => 'delete_currency', 'code' => $this->pick(['A1', 'ABCDEFGHIJ', 'GBP', 'USD'])],
            ['op' => 'update_currency', 'code' => 'USD', 'set' => $this->pick([['name' => $this->text()], ['decimals' => 3]])],
        ]);
    }

    // ---- Reading ---------------------------------------------------------

    private function read(string $l): array
    {
        $b = $this->books[$l];
        $account = ['ledger' => $l, 'account' => $this->chance(96) ? $this->pick(array_values($b['codes'])) : 'none'];
        $as = ($this->chance(50) ? ['as_of' => $this->chance(95) ? $this->day($l) : '2026-02-30'] : []) + ($this->chance(35) ? ['party' => $this->chance(95) ? $this->party() : ['user', '']] : []);
        $currency = $this->chance(35) ? ['currency' => $this->pick([$b['base'], $b['coin'], $b['money'], 'XXX', 'usd'])] : [];
        [$from, $to] = [$this->day($l), $this->day($l)];
        if ($from > $to && $this->chance(95)) {
            [$from, $to] = [$to, $from];
        }

        return match ($this->int(0, 8)) {
            0 => ['op' => 'balance'] + $account + $as + $currency,
            1 => ['op' => 'balances'] + $account + $as,
            2 => ['op' => 'base_balance'] + $account + $as,
            3 => ['op' => 'trial_balance', 'ledger' => $l] + array_diff_key($as, ['party' => 1]),
            4 => ['op' => 'income_statement', 'ledger' => $l, 'from' => $from, 'to' => $to],
            5, 6 => ['op' => 'statement', 'from' => $from, 'to' => $to, 'detailed' => $this->chance(50)] + $account + array_diff_key($as, ['as_of' => 1]) + $currency,
            7 => ['op' => 'verify'] + ($this->chance(50) ? ['ledger' => $l] : []),
            8 => ['op' => 'period_key', 'ledger' => $l, 'date' => $this->day($l)],
        };
    }

    /** Everything the ledger can tell, at the end. */
    private function inspection(string $l): array
    {
        $b = $this->books[$l];
        $starts = $this->model($l)->starts_on;
        $range = ['from' => $starts->subYear()->toDateString(), 'to' => $this->today($l)->addYear()->toDateString()];
        $ops = [['op' => 'trial_balance', 'ledger' => $l], ['op' => 'trial_balance', 'ledger' => $l, 'as_of' => $this->today($l)->subDays(45)->toDateString()], ['op' => 'income_statement', 'ledger' => $l] + $range];
        foreach (['cash', 'wallet', 'foreign_users', 'mixed', 'receivables', 'exchange', 'retained', 'depreciation'] as $role) {
            $ops[] = ['op' => 'balances', 'ledger' => $l, 'account' => $b['codes'][$role]];
        }
        foreach (['cash', 'exchange', 'foreign_users'] as $role) {
            $ops[] = ['op' => 'statement', 'ledger' => $l, 'account' => $b['codes'][$role], 'detailed' => $this->chance(50)] + $range;
        }

        return [...$ops, ['op' => 'verify', 'ledger' => $l]];
    }

    // ---- Values ----------------------------------------------------------

    private function up(string $l, string $role, int $amount, ?array $party = null, ?string $currency = null, ?int $base = null): array
    {
        return $this->line('up', $l, $role, $amount, $party, $currency, $base);
    }

    private function down(string $l, string $role, int $amount, ?array $party = null, ?string $currency = null, ?int $base = null): array
    {
        return $this->line('down', $l, $role, $amount, $party, $currency, $base);
    }

    private function line(string $way, string $l, string $role, int $amount, ?array $party, ?string $currency, ?int $base): array
    {
        return array_filter([$way => $this->books[$l]['codes'][$role], 'amount' => $amount, 'party' => $party, 'currency' => $currency, 'base' => $base, 'memo' => $this->chance(12) ? $this->text() : null], fn ($v) => $v !== null)
            + ($this->chance(2) && $currency === null ? ['currency' => $this->books[$l]['base']] : []);
    }

    private function value(string $l, string $currency, int $units): int
    {
        [$n, $d] = $this->books[$l]['rates'][$currency];

        return self::part($units, $n, $d);
    }

    /** @return array{0: int, 1: int} units and base value now, in the account's natural sign */
    private function holding(string $l, string $role, ?array $party, string $currency): array
    {
        try {
            $b = $this->runner->accounting->balance($this->model($l)->account($this->books[$l]['codes'][$role]), null, Ref::make($party), $currency);

            return [$b->amount, $b->baseAmount];
        } catch (Throwable) {
            return [0, 0];
        }
    }

    /** @return array{0: array{0: string, 1: string}, 1: int, 2: int} a party, mostly one that holds something, with its units and base value */
    private function holder(string $l, string $role, string $currency): array
    {
        $party = $this->party();
        if ($this->chance(92)) {
            foreach ($this->random->shuffleArray($this->parties()) as $p) {
                if ($this->holding($l, $role, $p, $currency)[0] > 0) {
                    $party = $p;
                    break;
                }
            }
        }

        return [$party, ...$this->holding($l, $role, $party, $currency)];
    }

    /** Some or all of what is held; rarely more. */
    private function share(int $held): int
    {
        return match (true) {
            $held <= 0 => $this->amount(),
            $this->chance(8) => $held + $this->int(1, 100),
            $this->chance(35) => $held,
            default => $this->int(1, $held),
        };
    }

    private function amount(): int
    {
        return match ($this->int(0, 9)) {
            0 => $this->int(1, 5),
            1 => $this->int(1, 9) * 1_000_000,
            default => $this->int(10, 200_000),
        };
    }

    private function today(string $l): CarbonImmutable
    {
        return $this->now->setTimezone($this->model($l)->timezone ?: 'UTC')->startOfDay()->shiftTimezone('UTC');
    }

    /** Mostly today or a day not long ago; sometimes ahead, or where the books are closed. */
    private function day(string $l): string
    {
        $today = $this->today($l);

        return $today->addDays(match (true) {
            $this->chance(55) => 0,
            $this->chance(75) => -$this->int(0, 25),
            $this->chance(50) => $this->int(1, 31),
            default => -$this->int(20, 200),
        })->toDateString();
    }

    private function closedDay(string $l): ?string
    {
        $periods = Period::query()->where('ledger_id', $this->model($l)->id)->where('status', '<>', 'open')->orderBy('starts_on')->get();

        return $periods->isEmpty() ? null : $this->pick($periods->all())->starts_on->addDays($this->int(0, 27))->toDateString();
    }

    private function model(string $l): Ledger
    {
        $id = $this->runner->names->id($l);

        return Ledger::query()->findOrFail($id);
    }

    private function ledger(): string
    {
        return $this->pick(array_keys($this->books));
    }

    private function parties(): array
    {
        return [['user', '1'], ['user', '2'], ['customer', '1'], ['customer', '2'], ['App\\Models\\User', '7'], ['user', 'علی/"q"'], ['user', 'a:b']];
    }

    private function party(): array
    {
        return $this->pick($this->parties());
    }

    private function text(): string
    {
        return $this->chance(50) ? 'Text '.$this->int(1, 99) : $this->pick(self::TEXTS);
    }

    private function int(int $min, int $max): int
    {
        return $this->random->getInt($min, $max);
    }

    private function chance(int $percent): bool
    {
        return $this->int(1, 100) <= $percent;
    }

    private function pick(array $values): mixed
    {
        return $values[$this->int(0, count($values) - 1)];
    }

    /** @param  array<string, int>  $weights */
    private function weighted(array $weights): string
    {
        $at = $this->int(1, array_sum($weights));
        foreach ($weights as $key => $weight) {
            if (($at -= $weight) <= 0) {
                return (string) $key;
            }
        }
    }

    /** |$value| * $n / $of, which may not fit 64 bits on the way. */
    private static function part(int $value, int $n, int $of): int
    {
        return BigInteger::of($value)->abs()->multipliedBy($n)->dividedBy($of, RoundingMode::Down)->toInt();
    }
}
