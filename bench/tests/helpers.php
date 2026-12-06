<?php

// The checks shared by the tests of bench/.

declare(strict_types=1);

namespace CellStream\Bench\Tests;

use DateTimeImmutable;

function check(string $name, mixed $expected, mixed $actual): bool
{
    if ($expected !== $actual) {
        echo "FAIL $name\n  expected " . var_export($expected, true) . "\n  actual   " . var_export($actual, true) . "\n";
        return false;
    }
    return true;
}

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
