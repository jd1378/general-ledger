<?php

declare(strict_types=1);

namespace Compat;

use Carbon\CarbonImmutable;

/** Writes a scenario by hand, one operation per line. Every operation is on ledger L1 unless it says otherwise. */
final class Story
{
    /** @var list<array<string, mixed>> */
    private array $ops = [];

    private int $entries = 0;

    private CarbonImmutable $now;

    /** @param  array<string, mixed>  $config */
    public function __construct(private readonly string $name, private readonly array $config = [], private readonly ?string $only = null)
    {
        $this->now = CarbonImmutable::parse('2026-03-15 10:00:00.000100', 'UTC');
    }

    /** @return array<string, mixed> */
    public function scenario(): array
    {
        return array_filter(['name' => $this->name, 'only' => $this->only, 'config' => $this->config ?: null, 'ops' => $this->ops]);
    }

    public function at(string $now): self
    {
        $this->now = CarbonImmutable::parse($now, 'UTC');

        return $this;
    }

    /** @param  array<string, mixed>  $with */
    public function op(string $op, array $with = []): self
    {
        $this->ops[] = ['op' => $op, 'at' => $this->now->format('Y-m-d\TH:i:s.u\Z')] + $this->on($op, $with);
        $this->now = $this->now->addMicroseconds(1_000_001);

        return $this;
    }

    /** @param  list<array<string, mixed>>  $ops  each with its "op" */
    public function together(array $ops, bool $rollback = false, ?string $isolation = null): self
    {
        return $this->op('transaction', array_filter(['rollback' => $rollback, 'isolation' => $isolation]) + ['ops' => array_map(fn (array $o) => ['op' => $o['op']] + $this->on($o['op'], $o), $ops)]);
    }

    /** USD, EUR, USDT and IRR, and a ledger with a chart that has an account of every kind. */
    public function books(string $ledger = 'L1', array $with = [], string $chart = ''): self
    {
        if ($this->ops === []) {
            foreach (['USD' => 2, 'EUR' => 2, 'USDT' => 6, 'IRR' => 0] as $code => $decimals) {
                $this->op('define_currency', ['code' => $code, 'decimals' => $decimals]);
            }
        }

        return $this->op('create_ledger', $with + ['as' => $ledger, 'name' => "Books {$ledger}", 'base' => 'USD', 'starts_on' => '2026-01-01', 'timezone' => 'UTC', 'exchange_account' => '7900'])
            ->chart('1000 asset group; 1100 asset <1000; 1110 asset EUR revaluable; 1150 asset USDT revaluable; 1160 asset USDT; 1200 asset required; 1260 asset EUR required; 1300 asset optional; 1400 asset never_negative; 1900 asset contra;
                2100 liability; 2140 liability required never_negative; 2150 liability USDT required never_negative revaluable; 2160 liability required revaluable; 2300 liability;
                3000 equity; 3100 equity contra; 3900 equity; 4000 revenue optional; 4100 revenue contra; 5000 expense; 5100 expense; 7900 revenue'.($chart === '' ? '' : "; {$chart}"), $ledger);
    }

    /** "1100 asset <1000 USD required": a code, a type, then flags, a parent or a currency in any order. */
    public function chart(string $rows, string $ledger = 'L1'): self
    {
        $chart = [];
        foreach (array_filter(array_map(trim(...), explode(';', $rows))) as $row) {
            [$code, $type] = $words = preg_split('/\s+/', $row);
            $account = ['code' => $code, 'name' => "Account {$code}", 'type' => $type];
            foreach (array_slice($words, 2) as $word) {
                $account += match (true) {
                    $word === 'group' => ['postable' => false],
                    in_array($word, ['required', 'optional'], true) => ['parties' => $word],
                    in_array($word, ['contra', 'revaluable', 'never_negative'], true) => [$word => true],
                    $word[0] === '<' => ['parent' => substr($word, 1)],
                    default => ['fixed_currency' => $word],
                };
            }
            $chart[] = $account;
        }

        return $this->op('seed_chart', ['ledger' => $ledger, 'chart' => $chart]);
    }

    public function last(): int
    {
        return $this->entries;
    }

    /** A number no alias has. */
    public function next(): int
    {
        return count($this->ops);
    }

    /** @param  array<string, mixed>  $with */
    public function post(string $date, string $lines, array $with = []): self
    {
        return $this->op('post', $this->draft($date, $lines, $with));
    }

    /** @param  array<string, mixed>  $with */
    public function preview(string $lines, array $with = []): self
    {
        return $this->op('preview', array_diff_key($this->draft('2026-03-10', $lines, $with), ['as' => 1]));
    }

    /**
     * @param  string  $lines  "+1150 100 USDT=90 @user:1, -1100 90, gain EUR 5": up or down, account, amount, currency=base, party
     * @param  array<string, mixed>  $with
     * @return array<string, mixed>
     */
    public function draft(string $date, string $lines, array $with = []): array
    {
        $as = $with['as'] ?? 'e'.++$this->entries;
        $parsed = [];
        foreach (array_filter(array_map(trim(...), explode(',', $lines))) as $line) {
            $words = preg_split('/\s+/', $line);
            if (in_array($words[0], ['gain', 'loss'], true)) {
                $parsed[] = [$words[0] => $words[1], 'base' => (int) $words[2]];

                continue;
            }
            $item = [$words[0][0] === '+' ? 'up' : 'down' => substr($words[0], 1), 'amount' => (int) $words[1]];
            foreach (array_slice($words, 2) as $word) {
                if ($word[0] === '@') {
                    $item['party'] = explode(':', substr($word, 1), 2);
                } elseif (str_contains($word, '=')) {
                    [$item['currency'], $base] = explode('=', $word);
                    $item['base'] = (int) $base;
                } else {
                    $item['currency'] = $word;
                }
            }
            $parsed[] = $item;
        }

        return ['as' => $as] + $with + ['source' => ['doc', $as], 'purpose' => 'issue', 'date' => $date, 'description' => "Entry {$as}", 'lines' => $parsed];
    }

    public function close(string ...$keys): self
    {
        foreach ($keys as $key) {
            $this->op('hard_close', ['key' => $key]);
        }

        return $this;
    }

    /** What the books say now. */
    public function look(string $ledger = 'L1', string ...$accounts): self
    {
        $this->op('trial_balance', ['ledger' => $ledger]);
        foreach ($accounts as $account) {
            $this->op('balances', ['ledger' => $ledger, 'account' => $account]);
        }

        return $this->op('verify', ['ledger' => $ledger]);
    }

    private function on(string $op, array $with): array
    {
        $global = ['define_currency', 'update_currency', 'delete_currency', 'create_ledger', 'configure', 'transaction', 'allocate', 'raw', 'foreign_keys'];
        unset($with['op']);
        if ($op === 'verify' && array_key_exists('ledger', $with) && $with['ledger'] === null) {
            unset($with['ledger']);

            return $with;
        }

        return (in_array($op, $global, true) || isset($with['ledger']) ? [] : ['ledger' => 'L1']) + $with;
    }
}
