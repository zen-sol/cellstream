<?php

// The report of §11: the JSONL lines of the runners against the thresholds,
// a line per threshold, PASS, FAIL or MISSING. Run by `scripts/bench report`.
//
//   report.php [--only=REGEX] [FILE...]
//
// Without files it reads every results/*.jsonl in the order of their names,
// that is of their dates; the last line of a measure wins, also one without a
// value ("failed", "timeout", "over"), which leaves it missing. The lines of
// the private memory have no threshold and change none. Exits 1 unless
// every threshold passes; with --only, unless every threshold whose name
// matches REGEX does: the others are printed as informative, when they are
// measured.

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use CellStream\Bench\Dataset;

const MIB = 1_048_576;

$only = getopt('', ['only:'], $rest)['only'] ?? '';
if (!is_string($only)) {
    fwrite(STDERR, "usage: report.php [--only=REGEX] [FILE...]\n");
    exit(2);
}
$files = array_slice($argv, $rest) ?: glob(__DIR__ . '/results/*.jsonl') ?: [];
/** @var array<string, int> $memory "library format dataset operation" => rss_net */
$memory = [];
/** @var array<string, float> $time "library format dataset operation" => median */
$time = [];
foreach ($files as $file) {
    foreach (file($file, FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES) ?: throw new RuntimeException("cannot read $file") as $text) {
        $line = json_decode($text, true, flags: JSON_THROW_ON_ERROR);
        $key = implode(' ', array_map(
            fn($field) => is_array($line) && is_string($line[$field] ?? null) ? $line[$field] : throw new RuntimeException("$file: a line without $field"),
            ['library', 'format', 'dataset', 'operation'],
        ));
        assert(is_array($line));
        if (array_key_exists('private_net', $line)) {
            continue;
        }
        // A time line has "median", a memory line has not; null in either, as
        // in a failed line, takes away the older value.
        if (array_key_exists('median', $line)) {
            // json_encode writes a whole float as an integer.
            $median = $line['median'];
            if (is_float($median) || is_int($median)) {
                $time[$key] = (float) $median;
            } else {
                unset($time[$key]);
            }
        } elseif (is_int($line['rss_net'] ?? null)) {
            $memory[$key] = $line['rss_net'];
        } else {
            unset($memory[$key]);
        }
    }
}

/**
 * Prints the line of a threshold and returns whether it passes; $pass is null
 * when a measure is missing. Null for a threshold out of $only.
 */
function verdict(string $only, ?bool $pass, string $name, string $values): ?bool
{
    $chosen = preg_match('{' . $only . '}', $name) === 1;
    if (!$chosen && $pass === null) {
        return null;
    }
    echo match ($pass) {
        true => 'PASS',
        false => 'FAIL',
        null => 'MISSING',
    }, " $name", $pass === null ? '' : ": $values", $chosen ? '' : ' (informative)', "\n";
    return $chosen ? $pass === true : null;
}

$passed = [];

function mib(int $bytes): string
{
    return sprintf('%.2f MiB', $bytes / MIB);
}

foreach (['csv', 'xlsx', 'ods', 'xls'] as $format) {
    $names = array_map(fn(Dataset $d) => $d->name, Dataset::catalog($format));
    foreach (['write', 'read', ...(in_array($format, Dataset::EDITABLE, true) ? ['edit', 'append'] : [])] as $operation) {
        $editing = in_array($operation, ['edit', 'append'], true);
        // xls has no M.
        foreach ($editing ? array_intersect(Dataset::EDITED, $names) : $names as $large) {
            $l = $memory["cellstream $format $large $operation"] ?? null;
            // (a): the large dataset against the small one of the same kind.
            $small = match ($large) {
                'L', 'empty-styled', 'full', 'full-3' => 'S',
                'pool-L' => 'pool-S',
                'styled-L' => 'styled-S',
                'wide-5K' => 'wide-1K',
                default => null,
            };
            if ($small !== null) {
                $s = $memory["cellstream $format $small $operation"] ?? null;
                $passed[] = verdict($only, $l === null || $s === null ? null : $l <= $s + 8 * MIB, "$format $operation (a) $large ≤ $small + 8 MiB", mib((int) $l) . ', ' . mib((int) $s));
            }
            // (b): the default budget of 64 MiB + 32; on wide Sheets only recorded.
            if (!str_starts_with($large, 'wide-')) {
                $passed[] = verdict($only, $l === null ? null : $l <= 96 * MIB, "$format $operation (b) $large ≤ 96 MiB", mib((int) $l));
            }
        }
        // Editing has no threshold of time.
        if ($editing) {
            continue;
        }
        // Time: xls has no M, L is the nearest (decision of the user).
        [$rival, $dataset, $strict] = match ($format) {
            'csv' => ['fgetcsv', 'M', false],
            'xls' => ['phpspreadsheet', 'L', true],
            default => ['openspout', 'M', false],
        };
        $ours = $time["cellstream $format $dataset $operation"] ?? null;
        $theirs = $time["$rival $format $dataset $operation"] ?? null;
        $passed[] = verdict(
            $only,
            $ours === null || $theirs === null ? null : ($strict ? $ours < $theirs : $ours <= $theirs),
            "$format $operation time $dataset cellstream " . ($strict ? '<' : '≤') . " $rival",
            sprintf('%.3f s, %.3f s', $ours, $theirs),
        );
    }
}

// 1 also when --only chooses no threshold.
exit(in_array(true, $passed, true) && !in_array(false, $passed, true) ? 0 : 1);
