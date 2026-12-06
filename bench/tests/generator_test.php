<?php

// The generator of the datasets of §11 gives the same numbers and rows on
// every machine and version: the expected values come from a separate
// implementation with unbounded integers, and the Rust port of 8.10 must
// give the same hashes. Run by scripts/bench; exits 1 on a failure.

declare(strict_types=1);

require __DIR__ . '/../vendor/autoload.php';

use CellStream\Bench\Rng;
use CellStream\Bench\Rows;

$passed = [];

function check(string $name, mixed $expected, mixed $actual): bool
{
    if ($expected !== $actual) {
        echo "FAIL $name\n  expected " . var_export($expected, true) . "\n  actual   " . var_export($actual, true) . "\n";
        return false;
    }
    return true;
}

$rng = new Rng(1);
$numbers = [];
for ($i = 0; $i < 4; $i++) {
    $numbers[] = sprintf('%016x', $rng->next());
}
$passed[] = check('xorshift128+ from seed 1', ['9e3779b97f4a7c15', '38fe3c2e337aabe9', '775efab7082a3fc2', '577844067d4737d8'], $numbers);

/**
 * The SHA-256 of the rows as text: a line per row, the Cells separated by
 * tabs, a float with 2 decimals, a bool as 1 or 0, a date as Y-m-d, the
 * Style index after a #.
 *
 * @param iterable<array{list<int|float|string|bool|DateTimeImmutable>, list<int>}> $rows
 */
function digest(iterable $rows): string
{
    $hash = hash_init('sha256');
    foreach ($rows as [$values, $styles]) {
        $cells = [];
        foreach ($values as $i => $value) {
            $cells[] = match (true) {
                is_float($value) => sprintf('%.2f', $value),
                is_bool($value) => $value ? '1' : '0',
                $value instanceof DateTimeImmutable => $value->format('Y-m-d'),
                default => (string) $value,
            } . (isset($styles[$i]) ? "#$styles[$i]" : '');
        }
        hash_update($hash, implode("\t", $cells) . "\n");
    }
    return hash_final($hash);
}

$passed[] = check('dataset S', '557ab871cfb7e19e8a3ffb9f9c61d577761ba4f9dd11ef364f50a65706766f22', digest(Rows::generate(1, 1000)));
$passed[] = check('dataset S, repeated strings', 'b803536f430eec1dce5ac3b9b2bad0c37a97e21e655220383cd75ec4936ba00e', digest(Rows::generate(1, 1000, pool: true)));
$passed[] = check('dataset S, Cells with Style', 'b87e255489cf850818462ab884847471f525ee455ed8b49415980ae2bea2cfab', digest(Rows::generate(1, 1000, styled: true)));

exit(in_array(false, $passed, true) ? 1 : 0);
