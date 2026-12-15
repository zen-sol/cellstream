<?php

// The time runner of §11: the JSONL lines of a run, 1 warm-up and 5
// repetitions per measure, the temporary space of the warm-up. Run by
// scripts/bench with the path of the extension as the argument; exits 1 on a
// failure.

declare(strict_types=1);

require __DIR__ . '/helpers.php';

use function CellStream\Bench\Tests\check;
use function CellStream\Bench\Tests\run_runner;

$passed = [];

// A stderr open under the temporary directory, as under scripts/check: the
// measured process inherits it, and it is not a temporary file of its own.
$stderr = tempnam(sys_get_temp_dir(), 'bench');
file_put_contents($stderr, "inherited\n");
[$status, $lines] = run_runner('time.php', $argv[1], '^cellstream (csv|ods) S ', [2 => ['file', $stderr, 'a']]);
$passed[] = check('runner exit', 0, $status);
@unlink($stderr);
$lines = array_values(array_filter($lines, fn($l) => is_array($l) && is_string($l['format']) && is_string($l['operation'])));
$passed[] = check('runner measures', ['csv write', 'csv read', 'ods write', 'ods read'], array_map(fn($l) => "$l[format] $l[operation]", $lines));
foreach ($lines as $line) {
    $name = "$line[format] $line[operation]";
    $repetitions = $line['repetitions'];
    $passed[] = check("$name repetitions", true, is_array($repetitions) && count($repetitions) === 5 && array_filter($repetitions, fn($t) => is_float($t) && $t > 0) === $repetitions);
    if (is_array($repetitions)) {
        sort($repetitions);
        $passed[] = check("$name median", $repetitions[2] ?? null, $line['median']);
    }
    $passed[] = check("$name machine", true, is_string($line['machine']) && $line['machine'] !== '');
    // The writer of ods keeps the content in a temporary file; csv and the readers need none.
    $passed[] = check("$name temp", $name === 'ods write', is_int($line['temp']) && $line['temp'] > 0);
    unset($line['repetitions'], $line['median'], $line['machine'], $line['temp'], $line['format'], $line['operation']);
    $passed[] = check("$name line", ['library' => 'cellstream', 'version' => phpversion('cellstream'), 'dataset' => 'S', 'rss_net' => null], $line);
}

exit(in_array(false, $passed, true) ? 1 : 0);
