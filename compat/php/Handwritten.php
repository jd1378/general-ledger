<?php

declare(strict_types=1);

namespace Compat;

/** What random scenarios rarely or never reach: exact limits, long runs, and rows planted behind the package's back. */
final class Handwritten
{
    /** @return array<string, array<string, mixed>> by name; those named "big-..." are too long to keep as fixtures */
    public static function all(): array
    {
        $all = [];
        foreach (get_class_methods(self::class) as $method) {
            if ($method !== 'all') {
                foreach (self::$method() as $story) {
                    $scenario = $story->scenario();
                    $all[$scenario['name']] = $scenario;
                }
            }
        }

        return $all;
    }

    private static function everyday(): iterable
    {
        $s = (new Story('everyday', ['numbering' => true]))->books('L1', ['owner' => ['team', '7'], 'timezone' => 'America/Toronto', 'name' => 'Acme Ltd']);
        $s->post('2026-01-05', '+1100 50000, +3000 50000', ['actor' => ['user', '1'], 'meta' => ['batch' => 7]])
            ->post('2026-01-10', '+1200 11000 @customer:7, +4000 10000, +2300 1000')
            ->post('2026-01-20', '+1100 6000, -1200 6000 @customer:7')
            ->post('2026-02-01', '+5000 9000, -1100 9000')
            ->post('2026-02-02', '+4100 500, -1100 500')
            ->post('2026-02-28', '+5100 300, +1900 300', ['adjusting' => true])
            ->post('2026-03-01', '+3100 700, -1100 700')
            ->post('2026-01-10', '+4000 10000, +2300 1000, +1200 11000 @customer:7', ['as' => 'again', 'source' => ['doc', 'e2'], 'description' => 'A retry on another day', 'meta' => ['other' => 1]])
            ->post('2026-01-10', '+1200 11000 @customer:8, +4000 10000, +2300 1000', ['as' => 'conflict', 'source' => ['doc', 'e2']])
            ->preview('+1200 11000 @customer:7, +4000 10000, +2300 1000')
            ->op('reverse', ['as' => 'r1', 'entry' => 'e4', 'reason' => '  Wrong supplier  ', 'actor' => ['user', '2']])
            ->op('reverse', ['as' => 'r2', 'entry' => 'e4', 'reason' => 'Again'])
            ->op('reverse', ['as' => 'r3', 'entry' => 'e4', 'reason' => 'Again', 'date' => '2026-03-01'])
            ->op('reverse', ['as' => 'r4', 'entry' => 'r1', 'reason' => 'Undo the undo'])
            ->post('2026-02-01', '+5000 9000, -1100 9000', ['as' => 'e4b', 'source' => ['doc', 'e4']]);
        foreach ([[], ['as_of' => '2026-01-31'], ['party' => ['customer', '7']], ['party' => ['customer', '8']], ['as_of' => '2026-01-15', 'party' => ['customer', '7'], 'currency' => 'USD'], ['currency' => 'EUR']] as $with) {
            $s->op('balance', ['account' => '1200'] + $with)->op('balances', array_diff_key(['account' => '1200'] + $with, ['currency' => 1]))->op('base_balance', array_diff_key(['account' => '1200'] + $with, ['currency' => 1]));
        }
        foreach (['1100', '1200', '4000', '4100', '1900'] as $account) {
            $s->op('statement', ['account' => $account, 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => $account, 'from' => '2026-01-15', 'to' => '2026-02-28', 'detailed' => true]);
        }
        yield $s->op('statement', ['account' => '1200', 'from' => '2026-01-11', 'to' => '2026-12-31', 'party' => ['customer', '7'], 'currency' => 'USD'])
            ->op('income_statement', ['from' => '2026-01-01', 'to' => '2026-01-31'])->op('income_statement', ['from' => '2026-01-01', 'to' => '2026-12-31'])
            ->op('trial_balance', ['as_of' => '2026-01-31'])->look();
    }

    private static function text(): iterable
    {
        $s = (new Story('text'))->books();
        $controls = implode('', array_map(fn (int $c) => mb_chr($c), range(1, 31)));
        $texts = [$controls, '"\\/\'`$<>&', "\u{7f}\u{80}\u{9f}\u{a0}\u{ad}", "\u{2028}\u{2029}\u{feff}\u{fffd}\u{ffff}", 'é ü ß ñ', 'سلام دنیا ۱۲۳', "می\u{200c}روم \u{202e}rtl\u{202c}", '😀👩‍👩‍👧🏳️‍🌈', "\u{10000}\u{10ffff}", "e\u{301} \u{e9}", '%s %d {0} ? :name', 'null', ' lead and trail ', '0'];
        foreach ($texts as $i => $text) {
            $lines = [['up' => '1200', 'amount' => 5, 'party' => ['customer', $text], 'memo' => $text], ['up' => '4000', 'amount' => 5, 'party' => ["type {$text}", (string) $i], 'memo' => $text]];
            $more = $text === ' lead and trail ' ? [] : ['actor' => ["type {$text}", $text]];
            $s->post('2026-03-10', '', ['source' => ["doc {$text}", "id {$text}"], 'purpose' => "why {$text}", 'description' => "x{$text}x", 'lines' => $lines, 'meta' => ["k{$text}" => $text, 'n' => [$text]]] + $more);
        }
        foreach ([' a ', "\t\n\r\u{b}a\u{b}", "\u{c}a\u{c}", "\u{85}a\u{85}", "\u{a0}a\u{a0}", "\u{2003}a\u{3000}", "\u{feff}a", ' ', "\u{b}", "\u{c}", "\u{a0}", "\u{3000}"] as $text) {
            $s->post('2026-03-10', '+1100 1, +4000 1', ['description' => $text])->op('reverse', ['as' => 'x'.$s->next(), 'entry' => 'e'.$s->last(), 'reason' => $text]);
        }
        $s->op('statement', ['account' => '1200', 'from' => '2026-03-01', 'to' => '2026-03-31', 'detailed' => true])->op('statement', ['account' => '1200', 'from' => '2026-03-01', 'to' => '2026-03-31', 'party' => ['customer', $texts[1]]]);
        $s->close('2026-01', '2026-02')->at('2026-04-02 08:00:00')->close('2026-03')->look('L1', '1200');
        yield $s;

        // What json_encode() makes of a meta: numbers, nesting, empty lists, keys.
        $s = (new Story('meta'))->books();
        foreach ([
            [], ['a' => null], ['a' => true, 'b' => false], ['n' => [0, -0.0, 1, -1, PHP_INT_MAX, PHP_INT_MIN]], ['f' => [0.1, 1.5, 1.0, 100.0, -2.0, 1e15, 1e16, 1e17, 1e21, 1e22, 1e100, 1.5e300, 1e-4, 1e-5, 1e-7, 0.1 + 0.2, 1 / 3, 123456789.12345678, 5e-324, 1.7976931348623157e308]],
            ['s' => "a/b \"c\" \\ é 😀 \u{2028} \u{7f} \u{0} \u{1f}"], ['nested' => ['x' => ['y' => ['z' => [[], [[]], ['']]]]]], ['z' => 1, 'a' => 2, 'M' => 3, 'é' => 4, 'a b' => 5, '' => 6], ['list' => ['a', 'b'], 'map' => ['1' => 'x', '2' => 'y']], ['long' => str_repeat('ab/', 400)],
        ] as $meta) {
            $s->post('2026-03-10', '+1100 1, +4000 1', ['meta' => $meta]);
        }
        yield $s;
    }

    private static function input(): iterable
    {
        $s = (new Story('input'))->books();
        $x = fn (int $n, string $c = 'x') => str_repeat($c, $n);
        $ok = '+1100 5, +4000 5';
        foreach ([[100, 128, 64, 500], [101, 1, 1, 1], [1, 129, 1, 1], [1, 1, 65, 1], [1, 1, 1, 501]] as [$type, $id, $purpose, $description]) {
            foreach (['x', '😀'] as $c) {
                $s->post('2026-03-10', $ok, ['source' => [$x($type, $c), $x($id, $c)], 'purpose' => $x($purpose, $c), 'description' => $x($description, $c)]);
            }
        }
        foreach ([['', '1', 'a'], ['doc', '', 'a'], ['doc', '1', ''], ['doc', '1', 'hold'], ['doc', '1', 'hold_end'], ['doc', '1', 'Hold'], ['accounting_entry', '1', 'a'], ['accounting_fiscal_year', '1', 'a'], ['accounting_revaluation', '1', 'a'], ["d\0", '1', 'a'], ['doc', "1\0", 'a'], ['doc', '1', "a\0"]] as [$type, $id, $purpose]) {
            $s->post('2026-03-10', $ok, ['source' => [$type, $id], 'purpose' => $purpose]);
        }
        foreach (['', '  ', "a\0b", " {$x(500)} "] as $description) {
            $s->post('2026-03-10', $ok, ['description' => $description]);
        }
        $line = fn (array $with) => [$with + ['up' => '1200', 'amount' => 5, 'party' => ['user', '1']], ['up' => '4000', 'amount' => 5]];
        foreach ([['memo' => $x(500, 'ژ')], ['memo' => $x(501, 'ژ')], ['memo' => ''], ['memo' => "\0"], ['party' => [$x(100), $x(64)]], ['party' => [$x(101), '1']], ['party' => ['user', $x(65)]], ['party' => ['user', '']], ['party' => ['a:b', '1']], ['party' => ['a', 'b:c']],
            ['party' => ["a\0", '1']], ['party' => ['a', "1\0"]], ['amount' => 0], ['amount' => -5], ['amount' => PHP_INT_MIN], ['base' => 5], ['base' => 4], ['base' => 0], ['base' => -5], ['currency' => 'USD'], ['currency' => 'usd'], ['currency' => 'U'], ['currency' => ''], ['currency' => 'ABCDEFGHIJK'],
            ['currency' => "USD\n"], ['currency' => "US\0"], ['currency' => 'XXX', 'base' => 5], ['currency' => 'EUR'], ['up' => '9999'], ['up' => ''], ['up' => '1000'], ['up' => '7900'], ['up' => "1200\0"], ['up' => $x(33)]] as $with) {
            $s->post('2026-03-10', '', ['lines' => $line($with)]);
        }
        foreach (['2026-02-30', '2026-02-29', '2024-02-29', '2026-3-1', '26-03-01', '2026-03-10 ', '2026-03-10T00:00:00', '', '0000-01-01', '10000-01-01', '2026-13-01', '-2026-01-01', "2026-03-10\n"] as $date) {
            $s->post($date, $ok)->op('period_key', ['date' => $date])->op('balance', ['account' => '1100', 'as_of' => $date]);
        }
        foreach ([['user', ''], [$x(101), '1'], ['user', $x(65)], ['a:b', '1'], ["a\0", '1']] as $actor) {
            $s->post('2026-03-10', $ok, ['actor' => $actor])->op('soft_close', ['key' => '2026-01', 'actor' => $actor])->op('reopen', ['key' => '2026-01', 'actor' => $actor])->op('hard_close', ['key' => '2026-01', 'actor' => $actor])
                ->op('reverse', ['as' => 'r', 'entry' => 'e1', 'reason' => 'x', 'actor' => $actor])->op('revalue', ['as' => 'v', 'date' => '2026-03-10', 'rates' => [], 'actor' => $actor])->op('year_end_close', ['as' => 'y', 'year' => '2025', 'retained' => '3900', 'actor' => $actor])
                ->op('create_ledger', ['as' => 'L9', 'name' => 'x', 'base' => 'USD', 'starts_on' => '2026-01-01', 'timezone' => 'UTC', 'owner' => $actor])
                ->op('hold_status', ['source' => $actor])->op('statement', ['account' => '1200', 'from' => '2026-01-01', 'to' => '2026-01-02', 'party' => $actor])->op('balances', ['account' => '1200', 'party' => $actor]);
        }
        // Statements and balances of what cannot be read.
        $s->op('balance', ['account' => '1000'])->op('balances', ['account' => '1000'])->op('base_balance', ['account' => '1000'])->op('statement', ['account' => '1000', 'from' => '2026-01-01', 'to' => '2026-01-02'])
            ->op('balance', ['account' => '1100', 'currency' => 'XXX'])->op('balance', ['account' => '1100', 'currency' => 'usd'])->op('statement', ['account' => '1100', 'from' => '2026-01-02', 'to' => '2026-01-01'])
            ->op('statement', ['account' => '1100', 'from' => '0001-01-01', 'to' => '9999-12-31'])->op('statement', ['account' => '1100', 'from' => '2026-01-01', 'to' => '2026-01-01', 'currency' => 'XXX'])->op('income_statement', ['from' => '2026-02-01', 'to' => '2026-01-01'])
            ->op('prepare_periods', ['from' => '2026-05-01', 'to' => '2026-04-01'])->op('prepare_periods', ['from' => '2026-03-01', 'to' => '2036-03-15'])->op('prepare_periods', ['from' => '2026-03-01', 'to' => '2036-03-16'])
            ->op('allocate', ['total' => 100, 'weights' => []])->op('allocate', ['total' => 100, 'weights' => [0, 0]])->op('allocate', ['total' => 100, 'weights' => [1, -1]])->op('allocate', ['total' => -100, 'weights' => [1, 1, 1, 0]])
            ->op('allocate', ['total' => PHP_INT_MAX, 'weights' => [PHP_INT_MAX, PHP_INT_MAX, 1]])->op('allocate', ['total' => PHP_INT_MIN, 'weights' => [1]])->op('allocate', ['total' => PHP_INT_MIN, 'weights' => [3, 5]])->op('allocate', ['total' => 0, 'weights' => [1, 2]]);
        yield $s->look();
    }

    private static function chart(): iterable
    {
        $s = (new Story('chart'))->books();
        foreach ([['name' => 'x', 'type' => 'asset'], ['code' => '1', 'type' => 'asset'], ['code' => '1', 'name' => 'x'], ['code' => '1', 'name' => 'x', 'type' => 'asset', 'post' => true], ['code' => '1', 'name' => 'x', 'type' => 'asset', 'postable' => 1], ['code' => '1', 'name' => 'x', 'type' => 'income'],
            ['code' => '1', 'name' => 'x', 'type' => 'asset', 'parties' => 'maybe'], ['code' => '1', 'name' => 'x', 'type' => 'asset', 'parent' => '9999'], ['code' => '1', 'name' => 'x', 'type' => 'asset', 'parent' => '1100'], ['code' => '1', 'name' => 'x', 'type' => 'expense', 'parent' => '1000'],
            ['code' => '1', 'name' => 'x', 'type' => 'asset', 'fixed_currency' => 'XXX'], ['code' => '1', 'name' => 'x', 'type' => 'asset', 'fixed_currency' => 'usd'], ['code' => '1', 'name' => 'x', 'type' => 'equity', 'revaluable' => true], ['code' => str_repeat('1', 33), 'name' => 'x', 'type' => 'asset'],
            ['code' => "1\0", 'name' => 'x', 'type' => 'asset'], ['code' => '1', 'name' => str_repeat('x', 256), 'type' => 'asset'], ['code' => '1', 'name' => '', 'type' => 'asset'], ['code' => '', 'name' => 'x', 'type' => 'asset'],
            ['code' => ' ', 'name' => 'x', 'type' => 'asset'], ['code' => '1', 'name' => " \t\n", 'type' => 'asset'], ['code' => '1100', 'name' => '', 'type' => 'asset'],
            ['code' => '1100', 'name' => 'x', 'type' => 'liability'], ['code' => '1100', 'name' => 'x', 'type' => 'asset', 'contra' => true, 'never_negative' => true], ['code' => '1100', 'name' => 'Not kept', 'type' => 'asset', 'revaluable' => true]] as $row) {
            $s->op('seed_chart', ['chart' => [['code' => 'new'.$s->next(), 'name' => 'Rolled back with the row that is refused', 'type' => 'asset'], $row]]);
        }
        $s->chart('1 asset; 1 asset')->op('seed_chart', ['chart' => []]);
        // An account below 64 others, then one more; then a subtree moved under it.
        $s->chart(implode('; ', array_map(fn (int $i) => "g{$i} asset group".($i > 1 ? ' <g'.($i - 1) : ''), range(1, 65))))->chart('g66 asset <g65')->chart('h1 asset group; h2 asset group <h1; h3 asset <h2')
            ->op('update_account', ['account' => 'h1', 'set' => ['parent' => 'g62']])->op('update_account', ['account' => 'h1', 'set' => ['parent' => 'g63']])->op('update_account', ['account' => 'h1', 'set' => ['parent' => 'g64']])->op('update_account', ['account' => 'g1', 'set' => ['parent' => 'g65']])->op('update_account', ['account' => 'g1', 'set' => ['parent' => 'g1']])
            ->op('update_account', ['account' => 'h1', 'set' => ['parent' => null]])->op('update_account', ['account' => 'h1', 'set' => ['is_postable' => true]])->op('update_account', ['account' => 'h3', 'set' => ['is_postable' => false]]);
        // Every rule of an account before and after it is used.
        foreach (['unused', 'used'] as $when) {
            foreach (['1300' => [['parties' => 'required'], ['parties' => 'optional'], ['fixed_currency' => 'EUR'], ['fixed_currency' => null], ['contra' => true], ['contra' => false], ['is_postable' => false], ['is_postable' => true], ['never_negative' => true], ['never_negative' => false], ['revaluable' => true], ['revaluable' => false],
                ['name' => 'Renamed'], ['name' => ''], ['name' => ' '], ['archived' => true], ['archived' => false], ['meta' => ['a' => '/']], ['meta' => null], ['code' => '1301'], ['type' => 'liability'], ['parent' => '1000'], ['parent' => null]], '7900' => [['never_negative' => true], ['contra' => true], ['parties' => 'optional']], '4000' => [['revaluable' => true]]] as $code => $changes) {
                foreach ($changes as $set) {
                    $s->op('update_account', ['account' => (string) $code, 'set' => $set]);
                }
            }
            $s->post('2026-03-10', '+1300 10 EUR=11, -1100 11');
        }
        $s->op('update_account', ['account' => '1300', 'set' => ['archived' => true]])->post('2026-03-10', '+1300 10, -1100 10')->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'It reaches an archived account'])
            ->op('update_account', ['account' => '7900', 'set' => ['archived' => true]])->post('2026-03-10', '+1110 10 EUR=11, -1100 11')->op('update_account', ['account' => '9999', 'set' => ['name' => 'x']]);
        yield $s->look();

        $s = (new Story('currencies'))->books();
        foreach ([['USD', 2], ['USD', 3], ['usd', 2], ['U', 2], ['', 2], ['ABCDEFGHIJ', 8], ['ABCDEFGHIJK', 2], ["USD\n", 2], ['AB1', 0], ['ZZZ', 9], ['ZZZ', -1]] as [$code, $decimals]) {
            $s->op('define_currency', ['code' => $code, 'decimals' => $decimals, 'name' => 'Name']);
        }
        yield $s->op('define_currency', ['code' => 'NEW', 'decimals' => 1, 'name' => str_repeat('n', 255)])->op('define_currency', ['code' => 'NEW2', 'decimals' => 1, 'name' => str_repeat('n', 256)])->op('define_currency', ['code' => 'NEW2', 'decimals' => 1, 'name' => "\0"])
            ->op('define_currency', ['code' => 'NEW', 'decimals' => 1, 'name' => 'Not kept'])->op('update_currency', ['code' => 'NEW', 'set' => ['name' => 'Kept']])->op('update_currency', ['code' => 'NEW', 'set' => ['name' => "a\0b"]])->op('update_currency', ['code' => 'NEW', 'set' => ['name' => '']])->op('update_currency', ['code' => 'NEW', 'set' => ['decimals' => 2]])->op('delete_currency', ['code' => 'NEW'])->op('delete_currency', ['code' => 'EUR'])->op('delete_currency', ['code' => 'USD']);
    }

    private static function settings(): iterable
    {
        $s = (new Story('ledger settings'))->books();
        foreach ([['base' => 'XXX'], ['base' => 'usd'], ['timezone' => 'Mars/Base'], ['timezone' => ''], ['timezone' => 'utc'], ['timezone' => 'US/Pacific'], ['calendar' => 'lunar'], ['calendar' => 'jalali', 'starts_on' => '0622-03-21'], ['calendar' => 'jalali', 'starts_on' => '0622-03-22'], ['fiscal_year_start_month' => 0], ['fiscal_year_start_month' => 13],
            ['starts_on' => '2026-02-30'], ['starts_on' => '0001-01-01'], ['name' => str_repeat('ن', 255)], ['name' => str_repeat('ن', 256)], ['name' => ''], ['name' => ' '], ['name' => "\0"], ['exchange_account' => str_repeat('7', 33)], ['exchange_account' => 'later'], ['exchange_account' => null]] as $i => $with) {
            $s->op('create_ledger', $with + ['as' => "M{$i}", 'name' => 'x', 'base' => 'USD', 'starts_on' => '2026-01-01', 'timezone' => 'UTC']);
        }
        $changes = [['timezone' => 'Asia/Tehran'], ['timezone' => 'nowhere'], ['base_currency' => 'EUR'], ['base_currency' => 'USD'], ['starts_on' => '2025-12-01'], ['starts_on' => '2026-02-01'], ['starts_on' => '2026-01-01'], ['fiscal_year_start_month' => 4], ['fiscal_year_start_month' => 0], ['fiscal_year_start_month' => 1],
            ['calendar' => 'jalali'], ['calendar' => 'monthly'], ['calendar' => 'lunar'], ['exchange_account' => '5100'], ['exchange_account' => '7900'], ['exchange_account' => null], ['exchange_account' => '7900'], ['name' => 'Renamed'], ['name' => str_repeat('n', 256)], ['name' => ''], ['exchange_account' => str_repeat('7', 33)], ['exchange_account' => "7\0"], ['timezone' => 'UTC'],
            ['owner' => ['team', '7']], ['owner' => ['team', '7']], ['owner' => ['a:b', 'ن'], 'name' => 'Owned'], ['owner' => ['refused', '1'], 'starts_on' => '2026-02-01'], ['owner' => ['refused', '1'], 'timezone' => 'nowhere'], ['owner' => [str_repeat('ن', 100), str_repeat('ن', 64)]], ['owner' => null]];
        $all = fn () => array_map(fn (array $set) => $s->op('update_ledger', ['set' => $set]), $changes);
        $all();
        $s->op('prepare_periods', ['from' => '2026-01-01', 'to' => '2026-01-31']);
        $all();
        $s->post('2026-01-10', '+1100 5, +4000 5');
        $all();
        $s->post('2026-01-11', '+1110 5 EUR=5, -1100 5');
        $all();
        $s->op('update_ledger', ['set' => ['exchange_account' => '4000']])->close('2026-01');
        $all();
        yield $s->look();

        foreach ([['', '1'], ['u', ''], [str_repeat('t', 101), '1'], ['u', str_repeat('i', 65)], ["u\0v", '1'], ['u', "1\0002"]] as $i => $owner) {
            yield (new Story("an owner that cannot be stored {$i}"))->books()->op('update_ledger', ['set' => ['owner' => $owner, 'name' => 'Not kept']]);
        }
    }

    private static function currencies(): iterable
    {
        $s = (new Story('exchange'))->books();
        foreach ([
            '+1150 100 USDT=90, -1100 90', '+1150 100 USDT=90, -1100 91', '+1150 100 USDT=90, -1100 92', '-1150 40 USDT=36, +1100 40, gain USDT 4', '-1150 40 USDT=36, +1100 40, gain USDT 3', '-1150 40 USDT=36, +1100 30, loss USDT 6',
            '+1150 10 USDT=9, +2150 10 USDT=9 @user:1', '+1150 10 USDT=9, +2150 10 USDT=10 @user:1', '+1150 10 USDT=9, +2150 10 USDT=11 @user:1', '+1150 10 USDT=9, +2150 10 USDT=12 @user:1', '+1150 10 USDT=9, +2150 10 USDT=7 @user:1',
            '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, gain EUR 2', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, gain EUR 1', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, gain EUR 3', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, loss EUR 2', '+1110 100 EUR=108, -1260 100 EUR=110 @c:1, loss EUR 2',
            '+1110 100 EUR=112, -1260 100 EUR=112 @c:1, gain EUR 5, loss EUR 5', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, gain EUR 5, loss EUR 3', '+1110 100 EUR=112, -1260 100 EUR=110 @c:1, gain USDT 2', '+1110 100 EUR=112, -1260 100 EUR=112 @c:1, gain USD 2', '+1100 5, +4000 5, gain EUR 2', 'gain EUR 2', 'gain EUR 2, loss EUR 2', 'gain EUR 2, loss USDT 2', 'gain XXX 2, loss USDT 2',
            '+1110 100 EUR=112, gain EUR 112', '+1110 100 EUR=112, -1150 50 USDT=112', '+1110 100 EUR=112, -1150 50 USDT=110', '+1110 100 EUR=112, -1150 50 USDT=109', '+1110 100 EUR=112, -1150 50 USDT=100, gain USDT 12', '+1110 100 EUR=112, -1150 50 USDT=100, gain EUR 12', '+1110 100 EUR=112, -1150 50 USDT=101, gain EUR 12',
            // Units one way and value the other; a currency that nets to zero beyond its own tolerance but within the entry's.
            '+1150 10 USDT=5, -1300 5 USDT=7, +1100 2', '+1150 10 USDT=10, -1160 10 USDT=7, +1110 5 EUR=5, -1100 8', '+1150 10 USDT=9, -1160 10 USDT=7, +1110 5 EUR=5, -1100 7', '+1150 1 USDT=0, +2150 1 USDT=0 @user:1', '+1150 1 USDT=0, -1300 1 EUR=0', '+1150 1 USDT=1, +2150 1 USDT=0 @user:1',
            // Lines of one currency at different rates.
            '+1150 100 USDT=100, +1160 100 USDT=50, +2150 150 USDT=120 @user:1, +2150 50 USDT=30 @user:2', '+1300 7 EUR=8, +1300 9 EUR=10 @p:1, -1110 16 EUR=18', '+1300 7 EUR=8, +1300 3 EUR=3, -1110 10 EUR=11', '+1300 7 EUR=8, -1300 7 EUR=8 @p:1', '+1300 7 EUR=8, -1300 7 EUR=8', '+1300 7, -1300 7 EUR=8', '+1300 7 EUR=8, -1300 8',
            '-1110 33 EUR=37, -1110 33 EUR=37, -1110 34 EUR=38, +1100 112', '-1110 33 EUR=37, -1110 33 EUR=37, -1110 34 EUR=38, +1100 115', '-1110 33 EUR=37, -1110 33 EUR=37, -1110 34 EUR=38, +1100 116', '+1110 5 EUR=5, +1150 5 USDT=5, -1100 10', '+1300 5 IRR=5, -1110 5 EUR=5, +1150 5 USDT=5, -1100 5',
        ] as $lines) {
            $s->preview($lines)->post('2026-03-10', $lines);
        }
        yield $s->op('statement', ['account' => '7900', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => '7900', 'from' => '2026-01-01', 'to' => '2026-12-31', 'currency' => 'EUR', 'detailed' => true])
            ->op('statement', ['account' => '1300', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => '1300', 'from' => '2026-01-01', 'to' => '2026-12-31', 'currency' => 'EUR'])->op('statement', ['account' => '1110', 'from' => '2026-01-01', 'to' => '2026-12-31', 'detailed' => true])->look('L1', '1110', '1150', '1160', '1300', '7900', '2150');

        $s = (new Story('no exchange account'))->books('L1', ['exchange_account' => null], '8000 asset; 8100 revenue EUR; 8200 revenue required; 8300 revenue optional; 8400 revenue never_negative; 8500 expense; 8600 revenue group');
        foreach ([null, '9999', '8000', '8100', '8200', '8400', '8600', '8300', '8500'] as $i => $code) {
            $s->op('update_ledger', ['set' => ['exchange_account' => $code]])->preview('+1150 100 USDT=90, -1100 90')->preview('+1150 10 USDT=9, +2150 10 USDT=9 @user:1')->preview('+1150 10 USDT=9, +2150 10 USDT=8 @user:1');
        }
        yield $s->post('2026-03-10', '+1150 100 USDT=90, -1100 90')->look();
    }

    private static function numbers(): iterable
    {
        [$max, $half] = [PHP_INT_MAX, 2 ** 62];
        $s = (new Story('largest numbers', ['max_line_amount' => null]))->books();
        $s->preview("+1100 {$max}, +4000 {$max}")->preview("+1100 {$max}, +5000 1, +4000 {$max}, +3000 1")->preview("-1100 {$max}, -1300 1, -4000 {$max}, -3000 1")->preview("+1150 {$max} USDT=1, +1160 1 USDT=1, -1100 2")->preview("-1150 {$max} USDT=1, -1160 1 USDT=1, +1100 2")
            ->preview("+1150 5 USDT={$max}, -1100 {$max}")->preview("+1110 {$half} EUR=1, +1110 {$half} EUR=1, -1100 2")->preview("-1110 {$half} EUR=1, -1110 {$half} EUR=1, +1100 2")->preview("+1100 {$half}, +4000 {$half}")
            ->post('2026-03-10', '+1100 '.($half - 1).', +4000 '.($half - 1))->op('verify')->post('2026-03-11', '+1100 1, +4000 1')->op('verify')->op('balance', ['account' => '1100'])->post('2026-03-11', '+1100 '.($half - 1).', +4000 '.($half - 1))->look('L1', '1100')
            ->op('statement', ['account' => '1100', 'from' => '2026-01-01', 'to' => '2026-12-31'])->post('2026-03-12', '+1100 1, +4000 1');
        // From here on nothing that sums the account can answer.
        yield $s->op('trial_balance')->op('balance', ['account' => '1100'])->op('balance', ['account' => '4000'])->op('balances', ['account' => '1100'])->op('base_balance', ['account' => '4000'])->op('income_statement', ['from' => '2026-01-01', 'to' => '2026-12-31'])
            ->op('statement', ['account' => '1100', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => '1100', 'from' => '2026-03-12', 'to' => '2026-12-31'])->op('verify')->at('2026-04-01 00:00')->close('2026-01', '2026-02', '2026-03');

        $s = (new Story('largest year', ['max_line_amount' => null, 'allow_early_close' => true, 'max_future_days' => null]))->books();
        yield $s->post('2026-03-10', "+1100 {$half}, +4000 {$half}")->post('2026-03-10', "+1300 {$half}, +4000 {$half}")->op('year_end_close', ['as' => 'y1', 'year' => '2026', 'retained' => '3900'])
            ->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'Too much'])->post('2026-03-10', '+1400 '.($half + 5).', +4000 '.($half + 5).' @c:1')->post('2026-03-10', '+1400 '.($half + 5).', +7000 '.($half + 5))->op('year_end_close', ['as' => 'y2', 'year' => '2026', 'retained' => '3900'])->op('trial_balance');

        yield (new Story('the line limit', ['max_line_amount' => 1000]))->books()->post('2026-03-10', '+1100 1000, +4000 1000')->post('2026-03-10', '+1100 1001, +4000 1001')->post('2026-03-10', '+1100 1001, +4000 1000, +3000 1')->post('2026-03-10', '+1150 9000 USDT=1000, -1100 1000')->post('2026-03-10', '+1150 9 USDT=1001, -1100 1000, -1300 1')
            ->post('2026-03-10', '+1100 1000, +1300 1000, +4000 1000, +3000 1000')->op('configure', ['set' => ['max_line_amount' => 0]])->post('2026-03-10', '+1100 1, +4000 1')->op('configure', ['set' => ['max_line_amount' => null]])->post('2026-03-10', '+1100 100000000000001, +4000 100000000000001');
    }

    private static function periods(): iterable
    {
        $s = (new Story('periods'))->books('L1', ['starts_on' => '2025-11-10']);
        $s->op('soft_close', ['key' => '2025-10'])->op('hard_close', ['key' => '2025-10'])->op('reopen', ['key' => '2025-10'])->op('soft_close', ['key' => '2025-12'])->op('soft_close', ['key' => '2026-03'])->op('hard_close', ['key' => '2026-04']);
        foreach (['2026-13', '2026-00', '2026-1', '26-01', '', '2026-01 ', "2026-01\n", '۲۰۲۶-۰۱'] as $key) {
            $s->op('soft_close', ['key' => $key])->op('hard_close', ['key' => $key])->op('reopen', ['key' => $key]);
        }
        $s->post('2025-11-09', '+1100 5, +4000 5')->post('2025-11-10', '+1100 5, +4000 5')->op('soft_close', ['key' => '2025-11', 'actor' => ['user', '1']])->op('soft_close', ['key' => '2025-11', 'actor' => ['user', '2']])->post('2025-11-20', '+1100 6, +4000 6')->post('2025-11-20', '+1100 7, +4000 7', ['adjusting' => true])->post('2025-11-21', '+1100 3, +4000 3', ['adjusting' => true, 'as' => 'extra'])
            ->op('soft_close', ['key' => '2025-12'])->op('hard_close', ['key' => '2025-12'])->op('hard_close', ['key' => '2025-11', 'actor' => ['user', '3']])->op('hard_close', ['key' => '2025-11'])->op('soft_close', ['key' => '2025-11'])->op('reopen', ['key' => '2025-11'])
            ->post('2025-11-20', '+1100 8, +4000 8', ['adjusting' => true])->op('hard_close', ['key' => '2025-12'])->op('year_end_close', ['as' => 'y1', 'year' => '2025', 'retained' => '3900'])->op('hard_close', ['key' => '2025-12'])->op('reopen', ['key' => '2025-11'])->op('soft_close', ['key' => '2025-12'])
            ->op('soft_close', ['key' => '2026-01'])->op('soft_close', ['key' => '2026-02'])->op('reopen', ['key' => '2026-03'])->op('reopen', ['key' => '2026-01', 'actor' => ['user', '4']])->op('reopen', ['key' => '2026-01'])->op('reopen', ['key' => '2026-02'])->op('reopen', ['key' => '2026-05'])
            ->op('soft_close', ['key' => '2026-01'])->op('reverse', ['as' => 'r1', 'entry' => 'extra', 'reason' => 'In a closed period: today'])->op('reverse', ['as' => 'r2', 'entry' => 'e4', 'reason' => 'Before its date', 'date' => '2025-11-19'])->op('reverse', ['as' => 'r2', 'entry' => 'e4', 'reason' => 'Closed', 'date' => '2025-12-31'])
            ->op('reverse', ['as' => 'r2', 'entry' => 'e4', 'reason' => 'Soft-closed, adjusting', 'date' => '2026-01-31'])->op('reverse', ['as' => 'r3', 'entry' => 'e2', 'reason' => 'Soft-closed, not adjusting', 'date' => '2026-01-31'])->op('reverse', ['as' => 'r3', 'entry' => 'e2', 'reason' => 'Too far', 'date' => '2026-04-16'])->op('reverse', ['as' => 'r3', 'entry' => 'e2', 'reason' => 'As far as it goes', 'date' => '2026-04-15'])
            ->op('prepare_periods', ['from' => '2020-01-01', 'to' => '2026-06-30']);
        yield $s->op('balance', ['account' => '1100', 'as_of' => '2025-11-30'])->op('balance', ['account' => '1100', 'as_of' => '2025-11-29'])->op('balance', ['account' => '1100', 'as_of' => '2025-12-31'])->op('trial_balance', ['as_of' => '2025-12-31'])->op('trial_balance', ['as_of' => '2026-01-15'])->look('L1', '1100', '4000', '3900');

        $s = (new Story('periods out of order', ['sequential_close' => false, 'allow_early_close' => true]))->books();
        yield $s->post('2026-01-10', '+1100 5, +4000 5')->post('2026-02-10', '+1100 7, +4000 7')->post('2026-03-10', '+1100 9, +4000 9')->op('soft_close', ['key' => '2026-02'])->op('reopen', ['key' => '2026-01'])->op('hard_close', ['key' => '2026-02'])->look('L1', '1100')->op('balance', ['account' => '1100', 'as_of' => '2026-02-28'])
            ->post('2026-01-11', '+1100 1, +4000 1', ['adjusting' => true])->op('reopen', ['key' => '2026-01'])->op('hard_close', ['key' => '2026-04'])->op('balance', ['account' => '1100'])->op('balance', ['account' => '1100', 'as_of' => '2026-03-31'])->op('hard_close', ['key' => '2026-12'])->op('year_end_close', ['as' => 'y1', 'year' => '2026', 'retained' => '3900'])
            ->op('configure', ['set' => ['max_future_days' => null]])->op('year_end_close', ['as' => 'y1', 'year' => '2026', 'retained' => '3900'])->op('hard_close', ['key' => '2027-02'])->op('hard_close', ['key' => '2026-01'])->op('hard_close', ['key' => '2026-03'])->look('L1', '1100', '3900');

        // Closed before the end, where that is allowed and where it is not (any more), and a day of grace for the clocks.
        yield (new Story('closed early', ['allow_early_close' => true]))->books()->close('2026-01', '2026-02', '2026-03', '2026-04')->op('verify')->op('configure', ['set' => ['allow_early_close' => false]])->op('verify')->at('2026-04-29 23:59')->op('verify')->at('2026-04-30 00:00')->op('verify');

        // Rows a raw writer left where a certificate goes.
        yield (new Story('stray certificate rows'))->books()->post('2026-01-10', '+1100 5, +4000 5')
            ->op('raw', ['sql' => "insert into accounting_period_balances (period_id, account_id, currency, party_key, net_amount, base_debit, base_credit) values ('{L1/2026-01}', '{L1/1200}', 'USD', 'user:1', 5, 5, 0)"])->op('verify')->close('2026-01')->look('L1', '1200');
    }

    private static function calendars(): iterable
    {
        $s = (new Story('dates'))->books()->books('L2', ['calendar' => 'jalali', 'starts_on' => '2024-03-20', 'timezone' => 'Asia/Tehran', 'fiscal_year_start_month' => 7])->books('L3', ['fiscal_year_start_month' => 7, 'starts_on' => '0001-01-01']);
        foreach (['0001-01-01', '0622-03-21', '0622-03-22', '0623-03-20', '1582-10-04', '1582-10-15', '1900-03-20', '1925-03-21', '1925-03-22', '1979-03-21', '2000-02-29', '2017-03-20', '2017-03-21', '2021-03-20', '2021-03-21', '2024-03-19', '2024-03-20', '2025-03-20', '2025-03-21', '2026-03-20', '2026-03-21', '2026-09-22', '2026-09-23', '2029-03-20', '2033-03-20', '2100-03-20', '2100-03-21', '9999-12-31'] as $date) {
            foreach (['L1', 'L2', 'L3'] as $ledger) {
                $s->op('period_key', ['ledger' => $ledger, 'date' => $date]);
            }
        }
        $s->op('prepare_periods', ['ledger' => 'L2', 'from' => '2024-03-20', 'to' => '2026-03-30'])->op('prepare_periods', ['ledger' => 'L3', 'from' => '2026-01-01', 'to' => '2026-03-30'])->op('soft_close', ['ledger' => 'L3', 'key' => '0001-01'])->op('year_end_close', ['ledger' => 'L3', 'as' => 'y0', 'year' => '0000', 'retained' => '3900'])
            ->op('year_end_close', ['ledger' => 'L3', 'as' => 'y0', 'year' => '9999', 'retained' => '3900'])->op('year_end_close', ['ledger' => 'L3', 'as' => 'y0', 'year' => 'abcd', 'retained' => '3900'])->op('year_end_close', ['ledger' => 'L2', 'as' => 'y0', 'year' => '1403', 'retained' => '3900']);
        yield $s->op('configure', ['set' => ['max_future_days' => null]])->post('9999-12-31', '+1100 5, +4000 5')->post('9999-11-30', '+1100 5, +4000 5', ['ledger' => 'L3'])->post('9998-12-31', '+1100 5, +4000 5')->look();

        // Today in the ledger's timezone, around midnight.
        foreach (['Pacific/Kiritimati', 'Pacific/Pago_Pago', 'Asia/Tehran', 'America/New_York'] as $i => $zone) {
            $s = (new Story("today in {$zone}", ['max_future_days' => 0]))->at('2026-03-31 09:59:59.999999')->books('L1', ['timezone' => $zone]);
            foreach (['2026-03-31 09:59:59.999999', '2026-03-31 10:00:00', '2026-03-31 11:00:00', '2026-03-31 20:29:59', '2026-03-31 20:30:00', '2026-04-01 03:59:59', '2026-04-01 04:00:00', '2026-04-01 11:00:00'] as $now) {
                $s->at($now)->post('2026-04-01', '+1100 5, +4000 5')->op('soft_close', ['key' => '2026-01'])->op('soft_close', ['key' => '2026-02'])->op('soft_close', ['key' => '2026-03'])->op('revalue', ['as' => 'v', 'date' => '2026-04-01', 'rates' => []]);
            }
            yield $s->look();
        }
    }

    private static function years(): iterable
    {
        foreach (['monthly' => ['2025-07-01', '2026-06-30', '2025', '2026-06', '2026-07-01 00:00'], 'jalali' => ['2024-03-20', '2025-03-20', '1403', '1403-12', '2025-03-20 20:30']] as $calendar => [$starts, $last, $year, $key, $after]) {
            $s = (new Story("year end {$calendar}", ['numbering' => true]))->at('2025-01-05 10:00')->books('L1', ['calendar' => $calendar, 'starts_on' => $starts, 'fiscal_year_start_month' => $calendar === 'jalali' ? 1 : 7, 'timezone' => $calendar === 'jalali' ? 'Asia/Tehran' : 'UTC']);
            $s->at("{$last} 10:00")->post($last, '+1100 900, +4000 600, +4000 300 @c:1')->post($last, '+5000 250, -1100 250')->post($last, '+4100 50, -1100 50')->post($last, '+1150 100 USDT=90, -1100 90')->post($last, '-1150 50 USDT=45, +1100 50, gain USDT 5')
                ->op('year_end_close', ['as' => 'y0', 'year' => $year, 'retained' => '3900'])->at($after);
            foreach (['3100', '1100', '4000', '2140', '1000', '9999'] as $code) {
                $s->op('year_end_close', ['as' => 'y0', 'year' => $year, 'retained' => $code]);
            }
            $s->op('year_end_close', ['as' => 'y1', 'year' => $year, 'retained' => '3900', 'actor' => ['user', '1']])->op('year_end_close', ['as' => 'same', 'year' => $year, 'retained' => '3900'])->op('year_end_close', ['as' => 'other', 'year' => $year, 'retained' => '3000'])
                ->op('update_account', ['account' => '3900', 'set' => ['never_negative' => true]])->op('update_account', ['account' => '3000', 'set' => ['never_negative' => true]])->op('year_end_close', ['as' => 'other', 'year' => $year, 'retained' => '3000'])->op('reverse', ['as' => 'r1', 'entry' => 'y1', 'reason' => 'Never']);
            // More than nine supplements: the runs are ordered by the number in their purpose.
            foreach (range(2, 12) as $i) {
                $s->post($last, "+1100 {$i}, +4000 {$i}")->op('year_end_close', ['as' => "y{$i}", 'year' => $year, 'retained' => '3900']);
            }
            $s->op('year_end_close', ['as' => 'same', 'year' => $year, 'retained' => '3900'])->op('income_statement', ['from' => $starts, 'to' => $last])->op('income_statement', ['from' => $last, 'to' => $last])->op('statement', ['account' => '4000', 'from' => $starts, 'to' => $last])->op('statement', ['account' => '3900', 'from' => $starts, 'to' => $last, 'detailed' => true]);
            yield $s->op('trial_balance', ['as_of' => $last])->op('hard_close', ['key' => $key])->look('L1', '3900', '7900', '4000');
        }

        $s = (new Story('years in order'))->at('2024-02-01 10:00')->books('L1', ['starts_on' => '2023-01-01']);
        $s->post('2023-05-05', '+1100 100, +4000 100')->post('2024-01-05', '+5000 30, -1100 30')->at('2027-01-10 10:00')->post('2025-06-06', '+1100 7, +4000 7')->post('2026-06-06', '+5000 9, -1100 9');
        foreach (['2024', '2026', '2025', '2023'] as $year) {
            $s->op('year_end_close', ['as' => "y{$year}", 'year' => $year, 'retained' => '3900']);
        }
        yield $s->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'In a year that is closed', 'date' => '2024-03-01'])->op('year_end_close', ['as' => 'y2025', 'year' => '2025', 'retained' => '3900'])->op('year_end_close', ['as' => 'y2024', 'year' => '2024', 'retained' => '3900'])->op('year_end_close', ['as' => 'y2022', 'year' => '2022', 'retained' => '3900'])
            ->op('year_end_close', ['as' => 'y2025', 'year' => '2025', 'retained' => '3900'])->op('year_end_close', ['as' => 'y2026', 'year' => '2026', 'retained' => '3900'])->op('year_end_close', ['as' => 'y2027', 'year' => '2027', 'retained' => '3900'])
            ->close(...array_map(fn (int $i) => sprintf('%d-%02d', 2023 + intdiv($i, 12), $i % 12 + 1), range(0, 25)))->look('L1', '3900')->op('income_statement', ['from' => '2023-01-01', 'to' => '2026-12-31']);

        // Revenue equal to expenses: a close without a line on retained earnings, which the entry's meta still names.
        yield (new Story('a year that nets to zero'))->at('2026-01-02 10:00')->books('L1', ['starts_on' => '2025-01-01'])->post('2025-05-05', '+1100 100, +4000 100')->post('2025-05-05', '+5000 100, -1100 100')->op('year_end_close', ['as' => 'y1', 'year' => '2025', 'retained' => '3900'])->op('year_end_close', ['as' => 'y2', 'year' => '2025', 'retained' => '3000'])
            ->post('2025-05-06', '+1100 1, +4000 1')->op('year_end_close', ['as' => 'y3', 'year' => '2025', 'retained' => '3000'])->op('year_end_close', ['as' => 'y3', 'year' => '2025', 'retained' => '3900'])->op('update_account', ['account' => '3900', 'set' => ['never_negative' => true]])->look();
    }

    private static function revaluations(): iterable
    {
        $s = (new Story('revaluation'))->books();
        $run = fn (string $as, string $date, int $eur, int $usdt = 100, array $with = []) => $s->op('revalue', ['as' => $as, 'date' => $date, 'rates' => ['EUR' => [$eur, 100], 'USDT' => [$usdt, 100]]] + $with);
        $run('v0', '2026-01-31', 110);
        $s->post('2026-01-10', '+1110 1001 EUR=1100, -1100 1100')->post('2026-01-10', '+1150 500 USDT=450, +2150 500 USDT=450 @user:1')->post('2026-01-10', '+1150 7 USDT=7, +2150 7 USDT=7 @user:2')->post('2026-01-11', '+1160 100 USDT=90, -1100 90')->post('2026-02-20', '-1110 1001 EUR=1000, +1100 1000');
        $run('v1', '2026-01-31', 120, 95, ['actor' => ['user', '1']]);
        $run('same', '2026-01-31', 120, 95);
        $run('v2', '2026-02-10', 130, 95);
        $run('early', '2026-02-05', 125, 95);
        $run('early', '2026-01-31', 125, 95);
        $run('future', '2026-03-16', 130);
        $s->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'Under a later one'])->op('reverse', ['as' => 'r2', 'entry' => 'v2', 'reason' => 'Wrong rate'])->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'Undone on a later date', 'date' => '2026-02-15']);
        $run('v3', '2026-02-12', 130, 95);
        $run('v3', '2026-02-15', 130, 95);
        $run('v4', '2026-02-28', 130, 90);
        // More than nine on one day.
        foreach (range(5, 16) as $i) {
            $run("v{$i}", '2026-03-01', 100 + $i, 100 + $i);
        }
        $run('same', '2026-03-01', 116, 116);
        $s->op('reverse', ['as' => 'r16', 'entry' => 'v16', 'reason' => 'The last'])->op('reverse', ['as' => 'r14', 'entry' => 'v14', 'reason' => 'Not the last'])->op('reverse', ['as' => 'r15', 'entry' => 'v15', 'reason' => 'The last that stands', 'date' => '2026-03-02']);
        $run('v17', '2026-03-01', 114, 114);
        $run('v17', '2026-03-02', 114, 114);
        foreach ([['1150/USDT' => -1], ['2150/USDT' => 1], ['1150/USDT' => PHP_INT_MAX], ['1150/USDT' => 0], ['2150/USDT' => PHP_INT_MIN], ['1110/EUR' => 5]] as $i => $values) {
            $run("w{$i}", '2026-03-03', 114, 114, ['values' => $values]);
        }
        yield $s->op('statement', ['account' => '1150', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => '7900', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('update_account', ['account' => '1150', 'set' => ['archived' => true]])->op('revalue', ['as' => 'v20', 'date' => '2026-03-05', 'rates' => ['EUR' => [1, 1], 'USDT' => [2, 1]]])
            ->op('update_ledger', ['set' => ['exchange_account' => null]])->look('L1', '1110', '1150', '1160', '2150', '7900');

        $s = (new Story('revaluation up to the limit'))->books()->post('2026-01-10', '+1150 100 USDT=90, -1100 90');
        foreach ([PHP_INT_MAX, 2 ** 62, -(2 ** 62), PHP_INT_MIN, 2 ** 62 - 1, 100] as $i => $value) {
            $s->op('revalue', ['as' => "v{$i}", 'date' => '2026-02-28', 'rates' => ['USDT' => [1, 1]], 'values' => ['1150/USDT' => $value]])->op('verify');
        }
        yield $s->look('L1', '1150', '7900');

        yield (new Story('revaluation under two later reversals'))->books()->post('2026-01-10', '+1150 100 USDT=90, -1100 90')->op('revalue', ['as' => 'v1', 'date' => '2026-01-31', 'rates' => ['USDT' => [105, 100]]])->op('revalue', ['as' => 'v2', 'date' => '2026-02-10', 'rates' => ['USDT' => [104, 100]]])
            ->op('reverse', ['as' => 'r2', 'entry' => 'v2', 'reason' => 'x', 'date' => '2026-03-12'])->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'x', 'date' => '2026-03-14'])->op('revalue', ['as' => 'v3', 'date' => '2026-02-28', 'rates' => ['USDT' => [103, 100]]])->op('revalue', ['as' => 'v3', 'date' => '2026-03-12', 'rates' => ['USDT' => [103, 100]]])->op('revalue', ['as' => 'v3', 'date' => '2026-03-14', 'rates' => ['USDT' => [103, 100]]]);

        yield (new Story('revaluation in closed periods'))->books()->post('2026-01-10', '+1110 1000 EUR=1100, -1100 1100')->op('soft_close', ['key' => '2026-01'])->op('revalue', ['as' => 'v1', 'date' => '2026-01-31', 'rates' => ['EUR' => [120, 100]]])->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'Keeps its date'])
            ->op('revalue', ['as' => 'v2', 'date' => '2026-01-31', 'rates' => ['EUR' => [125, 100]]])->close('2026-01')->op('revalue', ['as' => 'v3', 'date' => '2026-01-31', 'rates' => ['EUR' => [130, 100]]])->op('revalue', ['as' => 'v3', 'date' => '2026-01-31', 'rates' => ['EUR' => [125, 100]]])->op('reverse', ['as' => 'r2', 'entry' => 'v2', 'reason' => 'Today'])
            ->op('revalue', ['as' => 'v4', 'date' => '2025-12-31', 'rates' => ['EUR' => [130, 100]]])->op('revalue', ['as' => 'v4', 'date' => '2026-02-28', 'rates' => ['EUR' => [130, 100]]])->look('L1', '1110', '7900');
        yield (new Story('revaluation without an exchange account'))->books('L1', ['exchange_account' => null])->op('revalue', ['as' => 'v0', 'date' => '2026-01-31', 'rates' => []])->post('2026-01-10', '+1150 500 USDT=450, +2150 500 USDT=450 @user:1')->op('revalue', ['as' => 'v0', 'date' => '2026-01-31', 'rates' => ['USDT' => [90, 100]]])->op('revalue', ['as' => 'v1', 'date' => '2026-01-31', 'rates' => ['USDT' => [80, 100]]])->look();
    }

    private static function holds(): iterable
    {
        $w = fn (string $id) => ['source' => ['withdrawal', $id]];
        $s = (new Story('holds'))->books();
        $place = fn (string $id, int $amount, array $with = []) => $s->op('hold_place', $with + ['as' => "p{$id}", 'from' => '2150', 'held_in' => '2160', 'amount' => $amount, 'party' => ['user', '1'], 'currency' => 'USDT', 'base' => $amount] + $w($id));
        $s->post('2026-03-10', '+1150 1000 USDT=1000, +2150 1000 USDT=1000 @user:1')->post('2026-03-10', '+1100 500, +2140 500 @user:1');
        $place('1', 100, ['actor' => ['user', '1'], 'description' => 'Asked for']);
        $place('1', 100);
        $place('1', 101);
        $place('2', 901);
        $place('2', 900);
        $s->op('hold_status', $w('1'))->op('hold_status', $w('none'))->op('hold_settle', ['as' => 's0', 'paid_from' => '1150'] + $w('1'))->op('hold_settle', ['as' => 's0', 'paid_from' => '1150', 'paid_base' => 95] + $w('none'))->op('hold_settle', ['as' => 's1', 'paid_from' => '1150', 'paid_base' => 95, 'actor' => ['user', '9']] + $w('1'))
            ->op('hold_settle', ['as' => 's1b', 'paid_from' => '1150', 'paid_base' => 95, 'description' => 'A retry'] + $w('1'))->op('hold_settle', ['as' => 's1c', 'paid_from' => '1150', 'paid_base' => 94] + $w('1'))->op('hold_release', ['as' => 's1d'] + $w('1'))->op('hold_status', $w('1'));
        $place('1', 100);
        $s->op('reverse', ['as' => 'r1', 'entry' => 'p1', 'reason' => 'Never'])->op('reverse', ['as' => 'r1', 'entry' => 's1', 'reason' => 'Never'])->op('revalue', ['as' => 'v1', 'date' => '2026-03-15', 'rates' => ['USDT' => [110, 100]]])->op('hold_release', ['as' => 's2', 'description' => 'Cancelled'] + $w('2'))->op('hold_release', ['as' => 's2b'] + $w('2'))
            ->op('hold_settle', ['as' => 's2c', 'paid_from' => '1150', 'paid_base' => 900] + $w('2'))->look('L1', '2150', '2160', '1150', '7900');
        // In the base currency.
        foreach (['3' => [['paid_base' => 41], ['paid_base' => 40], []], '4' => [[], ['paid_base' => 40]]] as $id => $settles) {
            $place((string) $id, 40, ['from' => '2140', 'currency' => null, 'base' => null]);
            foreach ($settles as $i => $with) {
                $s->op('hold_settle', ['as' => "s{$id}{$i}", 'paid_from' => '1100'] + $with + $w((string) $id));
            }
        }
        // What cannot be a hold.
        foreach ([['from' => '2100'], ['from' => '1400'], ['from' => '2160'], ['held_in' => '2300'], ['held_in' => '1300'], ['held_in' => '2150'], ['held_in' => '2140'], ['from' => '9999'], ['held_in' => '9999'], ['source' => ['with:colon', '1']], ['source' => ['w', str_repeat('1', 65)]], ['source' => ['w', str_repeat('1', 64)]], ['source' => ['w', '']], ['source' => ['w', "1\0"]],
            ['amount' => 0], ['base' => null], ['base' => -1], ['party' => null], ['party' => ['user', '2']], ['currency' => 'EUR'], ['currency' => null, 'base' => null], ['description' => ''], ['description' => str_repeat('x', 501)]] as $i => $with) {
            $place("x{$i}", 5, $with);
        }
        $s->books('L2');
        $place('y1', 5, ['from_of' => 'L2']);
        // Something else under the held document; accounts archived meanwhile; a value past the line limit.
        $place('5', 10);
        $s->post('2026-03-10', '+2160 5 USDT=5 @withdrawal:5, +1150 5 USDT=5')->op('hold_release', ['as' => 's5'] + $w('5'))->op('reverse', ['as' => 'r5', 'entry' => 'e3', 'reason' => 'Moved away'])->post('2026-03-10', '+2160 5 @withdrawal:5, +1100 5')->op('hold_settle', ['as' => 's5', 'paid_from' => '1150', 'paid_base' => 10] + $w('5'));
        $s->op('reverse', ['as' => 'r6', 'entry' => 'e4', 'reason' => 'Moved away'])->op('update_account', ['account' => '2160', 'set' => ['archived' => true]]);
        $place('6', 10);
        $s->op('hold_release', ['as' => 's5'] + $w('5'))->op('update_account', ['account' => '2160', 'set' => ['archived' => false]]);
        $place('7', 100);
        $s->op('update_account', ['account' => '2150', 'set' => ['archived' => true]])->op('update_account', ['account' => '2160', 'set' => ['archived' => true]])->op('update_account', ['account' => '1160', 'set' => ['archived' => true]])->op('revalue', ['as' => 'v2', 'date' => '2026-03-15', 'rates' => ['USDT' => [9, 1]]])->op('configure', ['set' => ['max_line_amount' => 500]])
            ->op('hold_settle', ['as' => 's7', 'paid_from' => '1160', 'paid_base' => 900] + $w('7'))->op('hold_settle', ['as' => 's7', 'paid_from' => '1150', 'paid_base' => 901] + $w('7'))->op('hold_release', ['as' => 's7'] + $w('7'))->op('hold_release', ['as' => 's7b'] + $w('7'));
        yield $s->op('statement', ['account' => '2160', 'from' => '2026-01-01', 'to' => '2026-12-31', 'detailed' => true])->look('L1', '2140', '2150', '2160', '1150', '7900');

        // Placed today, ended by a server that thinks it is still the day before yesterday: on the day it was placed.
        $s = (new Story('a hold ended by a clock that is behind'))->books()->post('2026-03-10', '+1150 100 USDT=100, +2150 100 USDT=100 @user:1');
        foreach (['1', '2'] as $id) {
            $s->op('hold_place', ['as' => "p{$id}", 'from' => '2150', 'held_in' => '2160', 'amount' => 10, 'party' => ['user', '1'], 'currency' => 'USDT', 'base' => 10] + $w($id));
        }
        yield $s->at('2026-03-13 10:00')->op('hold_settle', ['as' => 's1', 'paid_from' => '1150', 'paid_base' => 10] + $w('1'))->op('hold_release', ['as' => 's2'] + $w('2'))->op('verify')->look('L1', '2150', '2160');

        // Rows that say they are a placement, but are not one.
        yield (new Story('false placements'))->books()->post('2026-03-10', '+1100 5, +2140 5 @user:1')->post('2026-03-10', '+1100 5, +1300 6, +2140 11 @user:1')->op('raw', ['sql' => "update accounting_entries set purpose = 'hold' where id in ('{e1}', '{e2}')"])
            ->op('hold_release', ['as' => 's1', 'source' => ['doc', 'e1']])->op('hold_settle', ['as' => 's2', 'source' => ['doc', 'e2'], 'paid_from' => '1100'])->op('hold_status', ['source' => ['doc', 'e1']])->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'Looks like a hold']);
    }

    private static function neverNegative(): iterable
    {
        $s = (new Story('never negative'))->books();
        yield $s->post('2026-03-10', '-2140 1 @user:1, -1100 1')->post('2026-03-10', '+1100 100, +2140 100 @user:1')->post('2026-03-10', '-2140 101 @user:1, -1100 101')->post('2026-03-09', '-2140 100 @user:1, -1100 100')->post('2026-03-20', '+1100 50, +2140 50 @user:1')->post('2026-03-15', '-2140 120 @user:1, -1100 120')
            ->post('2026-03-25', '-2140 120 @user:1, -1100 120')->post('2026-03-15', '-2140 60 @user:1, -1100 60')->post('2026-03-15', '-2140 30 @user:1, -1100 30')->post('2026-03-15', '-2140 10 @user:2, +2140 10 @user:1')->post('2026-03-15', '-2140 5 @user:1, -2140 5 @user:1, -1100 10')
            ->post('2026-03-15', '+1400 10, -1100 10')->post('2026-03-15', '-1400 11, +5000 11')->post('2026-03-15', '-1400 3 EUR=3, +1110 3 EUR=3')->post('2026-03-15', '+1400 3 EUR=3, +1400 4, -1100 7')->post('2026-03-15', '-1400 3 EUR=3, +1110 3 EUR=3')->op('reverse', ['as' => 'r1', 'entry' => 'e2', 'reason' => 'Charged back'])
            ->op('verify')->post('2026-03-15', '-2140 1 @user:1, -1100 1')->post('2026-03-15', '+1100 5, +2140 5 @user:1')->op('verify')->op('update_account', ['account' => '1100', 'set' => ['never_negative' => true]])->post('2026-03-15', '+5000 1, -1100 1')->op('update_account', ['account' => '1100', 'set' => ['never_negative' => false]])
            ->at('2026-04-02 10:00')->op('verify')->look('L1', '2140', '1400');
        // A contra account goes up on the other side.
        yield (new Story('never negative and contra'))->books('L1', [], '1950 asset contra never_negative; 4950 revenue contra never_negative optional')->post('2026-03-10', '+5000 10, +1950 10')->post('2026-03-10', '-1950 11, -1300 11')->post('2026-03-10', '-1950 10, -1300 10')->post('2026-03-10', '-4950 1, +1100 1')->post('2026-03-10', '+4950 5 @c:1, -1100 5')->post('2026-03-10', '-4950 5 @c:1, +1100 5')
            ->post('2026-03-10', '-4950 1 @c:1, +1100 1')->look('L1', '1950', '4950');
    }

    private static function numbering(): iterable
    {
        $sale = '+1100 5, +4000 5';
        $next = fn (string $series, string $scope = '2026') => ['op' => 'next_number', 'series' => $series, 'scope' => $scope];
        $s = (new Story('numbering'))->books();
        yield $s->post('2026-01-10', $sale)->op('configure', ['set' => ['numbering' => true]])->post('2026-01-11', $sale)->at('2027-01-05 10:00')->post('2027-01-01', $sale)->op('configure', ['set' => ['numbering' => false]])->post('2027-01-02', $sale)->op('configure', ['set' => ['numbering' => true, 'series' => 'GL']])->post('2027-01-03', $sale)
            ->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'Unnumbered year'])->op('reverse', ['as' => 'r2', 'entry' => 'e3', 'reason' => 'Numbered'])->together([$next('JE', '2027'), $next('GL', '2027'), $next('-JE'), $next('-'), $next(''), $next('INV'), $next('INV'), $next('INV', '2027'), $next('INV', ''), $next(str_repeat('S', 32)), $next(str_repeat('S', 33)), $next('INV', str_repeat('9', 33))])
            ->together([$next('INV'), $next('INV')], rollback: true)->together([$next('INV')])->op('next_number', ['series' => 'INV', 'scope' => '2026'])->at('2028-01-05 10:00')->post('2028-01-01', $sale)->post('2027-12-31', $sale)->look();
        yield (new Story('a series documents used', ['numbering' => true, 'series' => 'INV']))->books()->op('configure', ['set' => ['series' => 'JE']])->together([$next('INV'), $next('INV')])->op('configure', ['set' => ['series' => 'INV']])->post('2026-01-10', $sale)->together([$next('INV')])->op('configure', ['set' => ['series' => 'JE']])->post('2026-01-10', $sale)->together([$next('JE'), $next('INV')]);
        foreach (['A-1', '', str_repeat('S', 16), str_repeat('S', 17), str_repeat('س', 16), "J\0"] as $i => $series) {
            yield (new Story("series {$i}", ['numbering' => true, 'series' => $series]))->books()->post('2026-01-10', $sale)->post('2026-01-10', $sale)->look();
        }
        yield (new Story('seven digits', ['numbering' => true]))->books()->post('2026-01-10', $sale)->op('raw', ['sql' => "update accounting_sequences set next_value = 1000000 where series = '-JE'"])->op('raw', ['sql' => "update accounting_entries set number = 'JE-2026-999999' where id = '{e1}'"])->post('2026-01-10', $sale)->post('2026-01-10', $sale)->op('verify');
        yield (new Story('a rolled back posting gives its number back', ['numbering' => true]))->books()->together([['op' => 'post'] + $s->draft('2026-01-10', $sale, ['as' => 'a1']), ['op' => 'post'] + $s->draft('2026-01-10', $sale, ['as' => 'a2'])], rollback: true)->post('2026-01-10', $sale, ['as' => 'a3'])->post('2026-01-10', '+1100 5, +4000 6', ['as' => 'a4'])
            ->post('2026-01-10', '-2140 5 @user:1, -1100 5', ['as' => 'a5'])->post('2026-01-10', $sale, ['as' => 'a6'])->op('reverse', ['as' => 'r1', 'entry' => 'a1', 'reason' => 'It is gone'])->look();
    }

    private static function transactions(): iterable
    {
        $s = (new Story('isolation'))->books()->post('2026-01-10', '+1150 100 USDT=100, +2150 100 USDT=100 @user:1')->op('revalue', ['as' => 'v1', 'date' => '2026-01-31', 'rates' => ['USDT' => [110, 100]]])
            ->op('hold_place', ['as' => 'p1', 'source' => ['w', '1'], 'from' => '2150', 'held_in' => '2160', 'amount' => 10, 'party' => ['user', '1'], 'currency' => 'USDT', 'base' => 11]);
        $draft = fn (string $as, string $date, string $lines) => ['op' => 'post'] + $s->draft($date, $lines, ['as' => $as]);
        yield $s->together([
            $draft('a1', '2026-01-12', '+1100 5, +4000 5'), $draft('a2', '2026-02-12', '+1100 5, +4000 5'), ['op' => 'prepare_periods', 'from' => '2026-04-01', 'to' => '2026-04-02'], ['op' => 'soft_close', 'key' => '2026-01'], ['op' => 'reopen', 'key' => '2026-01'], ['op' => 'hard_close', 'key' => '2026-01'],
            ['op' => 'revalue', 'as' => 'v2', 'date' => '2026-02-28', 'rates' => ['USDT' => [120, 100]]], ['op' => 'year_end_close', 'as' => 'y1', 'year' => '2025', 'retained' => '3900'], ['op' => 'reverse', 'as' => 'r1', 'entry' => 'v1', 'reason' => 'x'], ['op' => 'reverse', 'as' => 'r2', 'entry' => 'a1', 'reason' => 'x'], ['op' => 'hold_release', 'as' => 's1', 'source' => ['w', '1']],
            ['op' => 'update_account', 'account' => '1300', 'set' => ['parties' => 'none']], ['op' => 'update_account', 'account' => '1300', 'set' => ['name' => 'Free']], ['op' => 'update_ledger', 'set' => ['starts_on' => '2025-12-01']], ['op' => 'update_ledger', 'set' => ['name' => 'Free']], ['op' => 'verify'], ['op' => 'purge'],
        ], isolation: 'repeatable read')->look();

        $s = (new Story('one transaction'))->books();
        yield $s->together([$draft('a1', '2026-01-12', '+1100 5, +4000 5'), $draft('a2', '2026-01-12', '+1100 5, +4000 6'), $draft('a3', '2026-01-12', '-2140 5 @user:1, -1100 5'), ['op' => 'reverse', 'as' => 'r1', 'entry' => 'a1', 'reason' => 'In the same breath'], ['op' => 'balance', 'account' => '1100'], ['op' => 'soft_close', 'key' => '2026-01'], ['op' => 'verify']])
            ->together([$draft('b1', '2026-02-12', '+1100 5, +4000 5'), ['op' => 'purge'], $draft('b2', '2026-02-12', '+1100 5, +4000 5')], rollback: true)->post('2026-02-12', '+1100 5, +4000 5', ['as' => 'b1'])->look();
    }

    private static function purges(): iterable
    {
        $s = (new Story('purge', ['numbering' => true]))->books()->books('L2');
        foreach (['L1', 'L2'] as $l) {
            $s->post('2026-01-10', '+1100 5, +4000 5', ['ledger' => $l, 'as' => "{$l}a", 'source' => ['doc', '1']])->post('2026-01-10', '+1150 100 USDT=100, +2150 100 USDT=100 @user:1', ['ledger' => $l, 'as' => "{$l}b", 'source' => ['doc', '2']])->op('reverse', ['ledger' => $l, 'as' => "{$l}r", 'entry' => "{$l}a", 'reason' => 'x'])->op('hard_close', ['ledger' => $l, 'key' => '2026-01']);
        }
        $s->op('reverse', ['as' => 'x', 'entry' => 'L2b', 'reason' => 'Of another ledger'])->post('2026-02-10', '', ['lines' => [['up' => '1100', 'amount' => 5, 'of' => 'L2'], ['up' => '4000', 'amount' => 5]]])->post('2026-02-10', '', ['lines' => [['up' => '1100', 'amount' => 5, 'of' => 'L1'], ['up' => '4000', 'amount' => 5]]])
            ->op('update_account', ['account' => '1100', 'parent_of' => 'L2', 'set' => ['parent' => '1000']])->op('purge')->op('purge');
        $s->post('2026-02-10', '+1100 5, +4000 5')->post('2026-02-10', '+1100 5, +4000 5', ['source' => ['doc', '1']])->preview('+1100 5, +4000 5')->op('reverse', ['as' => 'x', 'entry' => 'L1b', 'reason' => 'x'])->op('soft_close', ['key' => '2026-02'])->op('hard_close', ['key' => '2026-01'])->op('reopen', ['key' => '2026-01'])->op('prepare_periods', ['from' => '2026-02-01', 'to' => '2026-02-02'])
            ->op('revalue', ['as' => 'v', 'date' => '2026-02-01', 'rates' => []])->op('year_end_close', ['as' => 'y', 'year' => '2025', 'retained' => '3900'])->op('hold_status', ['source' => ['w', '1']])->op('hold_release', ['as' => 'h', 'source' => ['w', '1']])->together([['op' => 'next_number', 'series' => 'INV', 'scope' => '1']])->op('seed_chart', ['chart' => []])
            ->op('trial_balance')->op('income_statement', ['from' => '2026-01-01', 'to' => '2026-02-01'])->op('period_key', ['date' => '2026-01-01'])->op('verify')->op('verify', ['ledger' => 'L2'])->op('verify', ['ledger' => null])->op('purge', ['ledger' => 'L2'])->op('verify', ['ledger' => null]);
        yield $s;

        yield (new Story('foreign keys off', only: 'sqlite'))->books()->post('2026-01-10', '+1100 5, +4000 5')->op('foreign_keys', ['on' => false])->post('2026-01-10', '+1100 5, +4000 5')->post('2026-01-10', '+1100 5, +4000 5', ['source' => ['doc', 'e1']])->op('reverse', ['as' => 'r1', 'entry' => 'e1', 'reason' => 'x'])->op('foreign_keys', ['on' => true])->post('2026-01-10', '+1100 5, +4000 5');
    }

    /** Each on books of its own: a breach would hide the next. On PostgreSQL the CHECKs refuse some of them. */
    private static function tampering(): iterable
    {
        $books = fn (string $name, ?string $only = null) => (new Story("tampered: {$name}", ['numbering' => true], $only))->books()->books('L2')->post('2026-01-10', '+1100 5, +4000 5')->post('2026-01-11', '+1200 7 @c:1, +4000 6, +2300 1')->post('2026-01-12', '+1150 100 USDT=90, -1100 90')->post('2026-02-01', '+5000 3, -1100 3')->op('reverse', ['as' => 'r1', 'entry' => 'e4', 'reason' => 'x'])
            ->post('2026-01-10', '+1100 5, +4000 5', ['ledger' => 'L2', 'as' => 'o1'])->post('2026-02-01', '+1100 6, +4000 6', ['ledger' => 'L2', 'as' => 'o2'])->op('reverse', ['ledger' => 'L2', 'as' => 'o3', 'entry' => 'o2', 'reason' => 'x'])->close('2026-01');
        $t = 'update accounting_transfers set';
        $e = 'update accounting_entries set';
        $p = 'update accounting_periods set';
        foreach ([
            'a transfer is missing' => ["delete from accounting_transfers where entry_id = '{e2}' and seq = 2"], 'every transfer is missing' => ["delete from accounting_transfers where entry_id = '{e1}'"], 'the count is wrong' => ["{$e} transfer_count = 5 where id = '{e1}'"], 'a seq is out of range' => ["{$t} seq = 9 where entry_id = '{e2}' and seq = 1"],
            'a negative amount' => ["{$t} amount = -5, base_amount = -5 where entry_id = '{e1}'"], 'an empty transfer' => ["{$t} amount = 0, base_amount = 0 where entry_id = '{e1}'"], 'another base currency' => ["{$t} base_currency = 'EUR' where entry_id = '{e1}'"], 'base differs from amount' => ["{$t} base_amount = 6 where entry_id = '{e1}'"], 'a base amount changed' => ["{$t} base_amount = 91 where entry_id = '{e3}' and currency = 'USDT'"],
            'half a party' => ["{$t} debit_party_type = 'c' where entry_id = '{e1}'"], 'one account on both sides' => ["{$t} credit_account_id = debit_account_id where entry_id = '{e1}'"], 'an unknown kind' => ["{$t} kind = 'other' where entry_id = '{e1}'"], 'both amounts changed' => ["{$t} amount = 8, base_amount = 8 where entry_id = '{e1}'"],
            'an account type' => ["update accounting_accounts set type = 'income' where id = '{L1/3000}'"], 'a parties rule' => ["update accounting_accounts set parties = 'maybe' where id = '{L1/3000}'"], 'revaluable equity' => ["update accounting_accounts set revaluable = true where id = '{L1/3000}'"], 'a group account' => ["update accounting_accounts set is_postable = false where id = '{L1/1100}'"],
            'a fixed currency' => ["update accounting_accounts set fixed_currency = 'EUR' where id = '{L1/1100}'"], 'a required party' => ["update accounting_accounts set parties = 'required' where id = '{L1/2300}'"], 'a stray party' => ["update accounting_accounts set parties = 'none' where id = '{L1/1200}'"], 'a direct row on the exchange account' => ["{$t} kind = 'normal' where entry_id = '{e3}'"],
            'an account of another ledger' => ["{$t} debit_account_id = '{L2/1100}' where entry_id = '{e1}'"], 'a transfer of a ledger that does not exist' => ["{$t} ledger_id = '01nosuchledger000000000000' where entry_id = '{e1}'"], 'a transfer on another date' => ["{$t} entry_date = '2026-01-13' where entry_id = '{e1}'"], 'an entry is missing' => ["delete from accounting_entries where id = '{e1}'"], 'an account is missing' => ["delete from accounting_accounts where id = '{L1/2300}'"],
            'a key the calendar does not know' => ["{$p} key = '2026-13' where id = '{L1/2026-02}'"], 'a period moved' => ["{$p} ends_before = '2026-03-02' where id = '{L1/2026-02}'"], 'another fiscal year' => ["{$p} fiscal_year = '2025' where id = '{L1/2026-02}'"], 'an unknown status' => ["{$p} status = 'ajar' where id = '{L1/2026-02}'"],
            'an entry outside its period' => ["{$e} entry_date = '2026-02-03' where id = '{e1}'", "{$t} entry_date = '2026-02-03' where entry_id = '{e1}'"], 'the books start later' => ["update accounting_ledgers set starts_on = '2026-01-11' where id = '{L1}'"], 'a period of another ledger' => ["{$e} period_id = '{L2/2026-01}' where id = '{e1}'"],
            'a reversal without its flag' => ["{$e} is_reversal = false where id = '{r1}'"], 'a flag without a reversal' => ["{$e} is_reversal = true where id = '{e1}'"], 'a reversal that may be reversed' => ["{$e} reversed_is_reversal = null where id = '{r1}'"], 'a reversal of a reversal' => ["{$e} reverses_entry_id = '{r1}', is_reversal = true, reversed_is_reversal = false where id = '{e1}'"],
            'a reversal of a hold' => ["{$e} purpose = 'hold_end' where id = '{e4}'"], 'a reversal of a year-end close' => ["{$e} source_type = 'accounting_fiscal_year' where id = '{e4}'"], 'a reversal of another ledger' => ["{$e} reverses_entry_id = '{o1}' where id = '{r1}'"],
            'a reversal before its original' => ["{$e} entry_date = '2026-02-02' where id = '{e4}'", "{$t} entry_date = '2026-02-02' where entry_id = '{e4}'"], 'a reversal that is no mirror' => ["{$t} amount = 4, base_amount = 4 where entry_id = '{r1}'"], 'a reversed entry with another key' => ["{$e} source_id = 'other' where id = '{r1}'"],
            'a closed period reopened' => ["{$p} status = 'open' where id = '{L1/2026-01}'"], 'a closed period reopened without a trace' => ["{$p} status = 'open', closed_at = null, checksum = null, entry_count = null where id = '{L1/2026-01}'"], 'a checksum' => ["{$p} checksum = '".str_repeat('0', 64)."' where id = '{L1/2026-01}'"], 'a certified count' => ["{$p} entry_count = 4 where id = '{L1/2026-01}'"],
            'stored totals' => ["update accounting_period_balances set net_amount = net_amount + 1 where period_id = '{L1/2026-01}' and account_id = '{L1/1100}'"], 'stored totals are missing' => ["delete from accounting_period_balances where period_id = '{L1/2026-01}'"], 'a description' => ["{$e} description = 'Rewritten' where id = '{e1}'"],
            'a number is missing' => ["{$e} number = null where id = '{e2}'"], 'a gap' => ["{$e} number = 'JE-2026-000009' where id = '{e2}'"], 'a number with more zeros' => ["{$e} number = 'JE-2026-0000002' where id = '{e2}'"], 'a number with a letter' => ["{$e} number = 'JE-2026-00000a' where id = '{e2}'"], 'a short number' => ["{$e} number = 'JE-2026-2' where id = '{e2}'"],
            'a number of another year' => ["insert into accounting_sequences (ledger_id, series, scope, next_value) values ('{L1}', '-JE', '2025', 2)", "{$e} number = 'JE-2025-000001' where id = '{e2}'"], 'two series in a year' => ["insert into accounting_sequences (ledger_id, series, scope, next_value) values ('{L1}', '-GL', '2026', 2)", "{$e} number = 'GL-2026-000001' where id = '{r1}'"],
            'a period is missing' => ["delete from accounting_periods where id = '{L1/2026-02}'"], 'a closed period is missing' => ["delete from accounting_periods where id = '{L1/2026-01}'"], 'a ledger is missing' => ["delete from accounting_ledgers where id = '{L2}'"], 'only the periods of a ledger are left' => ["delete from accounting_ledgers where id = '{L2}'", "delete from accounting_accounts where ledger_id = '{L2}'"],
            'a false year-end close' => ["{$e} source_type = 'accounting_fiscal_year', source_id = '{L1}:2026', purpose = 'year_end_close' where id = '{e1}'"], 'a false year-end close of the year 0000' => ["{$e} source_type = 'accounting_fiscal_year', source_id = '{L1}:0000', purpose = 'year_end_close', is_adjustment = true where id = '{e1}'"], 'a false year-end close of no year' => ["{$e} source_type = 'accounting_fiscal_year', source_id = '{L1}:none', purpose = 'year_end_close:2', is_adjustment = true where id = '{e1}'"],
            'a false revaluation' => ["{$e} source_type = 'accounting_revaluation', source_id = '{L1}:2026-01-11', purpose = 'revaluation:2' where id = '{e1}'"], 'a false revaluation with the key of one' => ["{$e} source_type = 'accounting_revaluation', source_id = '{L1}:2026-01-10', purpose = 'revaluation:2' where id = '{e1}'"], 'a false revaluation with another purpose' => ["{$e} source_type = 'accounting_revaluation', source_id = '{L1}:2026-01-10', purpose = 'revaluation:02' where id = '{e1}'"],
            'no counter' => ["delete from accounting_sequences where series = '-JE' and ledger_id = '{L1}'"], 'a counter that went ahead' => ["update accounting_sequences set next_value = next_value + 2 where series = '-JE' and ledger_id = '{L1}'"], 'a counter that went back' => ["update accounting_sequences set next_value = 3 where series = '-JE' and ledger_id = '{L1}'"],
        ] as $name => $statements) {
            $s = $books($name);
            foreach ($statements as $sql) {
                $s->op('raw', ['sql' => $sql]);
            }
            yield $s->op('verify')->op('verify', ['ledger' => null])->op('trial_balance')->op('reverse', ['as' => 'z1', 'entry' => 'e4', 'reason' => 'Again'])->post('2026-02-10', '+1100 5, +4000 5', ['as' => 'z2']);
        }
        yield $books('a fraction', 'sqlite')->op('raw', ['sql' => "{$t} amount = 5.5, base_amount = 5.5 where entry_id = '{e1}'"])->op('verify');
        yield $books('the view shows one side', 'sqlite')->op('raw', ['sql' => 'drop view accounting_transfer_sides'])->op('verify')->op('raw', ['sql' => "create view accounting_transfer_sides as select t.id as transfer_id, t.entry_id, t.ledger_id, t.entry_date, t.seq, 'debit' as side, t.debit_account_id as account_id, t.debit_party_type as party_type, t.debit_party_id as party_id, t.currency, t.amount as amount, t.base_amount as base_amount, t.debit_memo as memo, t.kind from accounting_transfers t"])->op('verify');
        // Under the totals of a closed period "a:b" and "1" read like "a" and "b:1".
        $s = (new Story('a party type with a colon'))->books()->post('2026-01-10', '+1200 7 @customer:1, +4000 7')->post('2026-02-10', '+1200 5 @customer:1, +4000 5')->op('raw', ['sql' => "{$t} debit_party_type = 'customer:eu' where entry_id = '{e1}'"]);
        foreach (['2026-01', '2026-02'] as $key) {
            $s->op('base_balance', ['account' => '1200', 'party' => ['customer:eu', '1']])->op('balance', ['account' => '1200', 'party' => ['customer:eu', '1'], 'as_of' => '2026-01-31'])->op('statement', ['account' => '1200', 'party' => ['customer:eu', '1'], 'from' => '2026-02-01', 'to' => '2026-12-31'])->close($key);
        }
        yield $s->op('balances', ['account' => '1200', 'party' => ['customer:eu', '1']])->op('balances', ['account' => '1200', 'party' => ['customer', '1']])->op('balances', ['account' => '1200']);
        // A revaluation written by a server whose clock is far ahead: every later entry still sorts after it.
        yield (new Story('a revaluation id ahead of the clock'))->books()->post('2026-01-10', '+1150 100 USDT=100, -1100 100')->op('revalue', ['as' => 'v1', 'date' => '2026-01-31', 'rates' => ['USDT' => [110, 100]]])->op('raw', ['sql' => "{$t} entry_id = '06zzzzzzzzzzzzzzzzzzzzzzzz' where entry_id = '{v1}'"])->op('raw', ['sql' => "{$e} id = '06zzzzzzzzzzzzzzzzzzzzzzzz' where id = '{v1}'", 'renames' => ['v1' => '06zzzzzzzzzzzzzzzzzzzzzzzz']])
            ->post('2026-01-31', '+1100 5, +4000 5')->op('revalue', ['as' => 'v2', 'date' => '2026-01-31', 'rates' => ['USDT' => [120, 100]]])->post('2026-01-31', '+1100 6, +4000 6')->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'Under a later one'])->op('reverse', ['as' => 'r2', 'entry' => 'v2', 'reason' => 'x'])->op('reverse', ['as' => 'r1', 'entry' => 'v1', 'reason' => 'x'])->op('statement', ['account' => '7900', 'from' => '2026-01-01', 'to' => '2026-12-31'])->op('statement', ['account' => '1100', 'from' => '2026-01-01', 'to' => '2026-12-31']);
    }

    private static function big(): iterable
    {
        // Statement pages of 500: over many entries, and within one entry.
        $s = (new Story('big-statements'))->books();
        for ($i = 1; $i <= 1_003; $i++) {
            $s->post(sprintf('2026-03-%02d', $i % 14 + 1), "+1100 {$i}, +4000 {$i}");
        }
        $lines = [['up' => '4000', 'amount' => 1_300]];
        for ($i = 0; $i < 1_300; $i++) {
            $lines[] = ['up' => '1100', 'amount' => 1, 'memo' => "line {$i}"];
        }
        $s->post('2026-03-10', '', ['lines' => $lines]);
        foreach ([false, true] as $detailed) {
            $s->op('statement', ['account' => '1100', 'from' => '2026-01-01', 'to' => '2026-12-31', 'detailed' => $detailed])->op('statement', ['account' => '4000', 'from' => '2026-03-05', 'to' => '2026-03-10', 'detailed' => $detailed, 'currency' => 'USD']);
        }
        yield $s->look();

        // More breaches of one kind than a check lists: how many it lists, and that it says so.
        $many = fn (string $name) => (new Story("big-breaches: {$name}", ['max_future_days' => null]))->books();
        $s = $many('transfers');
        $s->post('2026-03-10', '', ['lines' => array_merge([['up' => '4000', 'amount' => 1_100]], array_map(fn (int $i) => ['up' => '1100', 'amount' => 1, 'memo' => "m{$i}"], range(1, 1_100)))]);
        yield $s->op('raw', ['sql' => "update accounting_transfers set kind = 'other'"])->op('raw', ['sql' => "update accounting_accounts set is_postable = false where id = '{L1/1100}'"])->op('raw', ['sql' => "update accounting_transfers set amount = 2 where entry_id = '{e1}'"])->op('verify', ['summary' => true]);
        $s = $many('entries');
        for ($i = 1; $i <= 1_002; $i++) {
            $s->post('2026-03-10', "+2140 {$i} @u:{$i}, +1100 {$i}", ['as' => "e{$i}"])->op('reverse', ['as' => "r{$i}", 'entry' => "e{$i}", 'reason' => 'x']);
        }
        yield $s->op('raw', ['sql' => "update accounting_entries set transfer_count = 2, entry_date = '2025-03-10', reversed_is_reversal = null, purpose = 'hold'"])->op('verify', ['summary' => true]);
        $s = $many('balances');
        for ($i = 1; $i <= 1_001; $i++) {
            $s->post('2026-03-10', "+1100 {$i}, +2140 {$i} @u:{$i}")->post('2026-03-10', "+1160 5 USDT=5, -1300 5 USDT=5 @u:{$i}")->post('2026-03-10', "-1160 5 USDT=6, +1300 5 USDT=6 @u:{$i}")->post('2026-03-10', "-2140 {$i} @u:{$i}, -1100 {$i}")->op('reverse', ['as' => "r{$i}", 'entry' => 'e'.($i * 4 - 3), 'reason' => 'x']);
        }
        yield $s->op('verify', ['summary' => true]);
    }
}
