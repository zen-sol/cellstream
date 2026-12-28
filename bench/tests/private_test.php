<?php

// The runner of the private memory of §11: the JSONL lines of a run with few
// processes on S. Run by scripts/bench with the extension loaded and its path
// as the argument; exits 1 on a failure.

declare(strict_types=1);

require __DIR__ . '/../vendor/autoload.php';
require __DIR__ . '/helpers.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

use function CellStream\Bench\Tests\check;
use function CellStream\Bench\Tests\run_runner;

$passed = [];
$quiet = [1 => ['file', '/dev/null', 'w'], 2 => ['file', '/dev/null', 'w']];
putenv('BENCH_PROCESSES=3');
putenv('BENCH_DATASET=S');

// A line per measure, with the private memory per process net of the
// baseline; PhpSpreadsheet is never measured.
[$status, $lines] = run_runner('private.php', $argv[1], '^(cellstream|phpspreadsheet) (csv|xls) ', $quiet);
$passed[] = check('runner exit', 0, $status);
$passed[] = check('runner lines', [['csv', 'write'], ['csv', 'read'], ['xls', 'write'], ['xls', 'read']], array_map(fn($l) => is_array($l) ? [$l['format'], $l['operation']] : null, $lines));
foreach ($lines as $line) {
    assert(is_array($line));
    // Less than the 64 MiB of the budget: the parent and the shared pages are
    // not counted.
    $passed[] = check('runner private', true, is_int($line['private_net']) && $line['private_net'] > 0 && $line['private_net'] < 64 << 20);
    unset($line['private_net'], $line['format'], $line['operation']);
    $passed[] = check('runner line', ['library' => 'cellstream', 'version' => phpversion('cellstream'), 'dataset' => 'S', 'processes' => 3], $line);
}

// A competitor that fails leaves a line without measure and the run goes on;
// cellstream stops it. Both read the short data/S.csv.
$short = __DIR__ . '/../data/S.csv';
Libraries::all()['cellstream']->write(new Dataset('small', 40, 20), 'csv', $short);
[$status, $lines] = run_runner('private.php', $argv[1], '^(openspout|fgetcsv) csv S read$', $quiet);
$passed[] = check('failed exit', 0, $status);
$passed[] = check('failed lines', ['openspout', 'fgetcsv'], array_column($lines, 'library'));
foreach ($lines as $line) {
    assert(is_array($line));
    unset($line['library']);
    $passed[] = check('failed line', ['version' => null, 'format' => 'csv', 'dataset' => 'S', 'operation' => 'read', 'private_net' => null, 'failed' => true, 'processes' => 3], $line);
}
[$status, $lines] = run_runner('private.php', $argv[1], '^cellstream csv S read$', $quiet);
$passed[] = check('cellstream failure', [255, []], [$status, $lines]);
// The runners write it again when it is missing.
unlink($short);

// Without BENCH_DATASET the measures are on M, and on L in xls; a competitor
// past the limit of time leaves a line with the limit.
putenv('BENCH_DATASET');
putenv('BENCH_TIMEOUT=1');
[$status, $lines] = run_runner('private.php', $argv[1], '^openspout xlsx \S+ write$', $quiet);
$passed[] = check('timeout', [0, [['library' => 'openspout', 'version' => null, 'format' => 'xlsx', 'dataset' => 'M', 'operation' => 'write', 'private_net' => null, 'timeout' => 1, 'processes' => 3]]], [$status, $lines]);
putenv('BENCH_TIMEOUT');
$passed[] = check('no file left', [], glob(__DIR__ . '/../data/written-*'));

exit(in_array(false, $passed, true) ? 1 : 0);
