<?php

// The report of §11: report.php on JSONL lines written by hand prints a line
// per threshold, PASS, FAIL or MISSING, and exits 1 unless every threshold
// passes. Run by scripts/bench; exits 1 on a failure.

declare(strict_types=1);

require __DIR__ . '/../vendor/autoload.php';
require __DIR__ . '/helpers.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

use function CellStream\Bench\Tests\check;

const MIB = 1_048_576;

/**
 * The printed lines and the exit status of report.php on $lines, and on the
 * lines of a $later file, with its --only.
 *
 * @param list<array<string, mixed>> $lines
 * @param list<array<string, mixed>>|null $later
 * @return array{list<string>, int}
 */
function report(array $lines, ?array $later = null, ?string $only = null): array
{
    $files = [];
    foreach ($later === null ? [$lines] : [$lines, $later] as $fileLines) {
        $files[] = $file = tempnam(sys_get_temp_dir(), 'report');
        file_put_contents($file, implode('', array_map(fn($l) => json_encode($l, JSON_THROW_ON_ERROR) . "\n", $fileLines)));
    }
    $process = proc_open([PHP_BINARY, __DIR__ . '/../report.php', ...($only === null ? [] : ["--only=$only"]), ...$files], [1 => ['pipe', 'w']], $pipes) ?: throw new RuntimeException('cannot start the report');
    $output = (string) stream_get_contents($pipes[1]);
    $status = proc_close($process);
    array_map('unlink', $files);
    return [explode("\n", rtrim($output, "\n")), $status];
}

/** @return array<string, mixed> */
function memory(string $library, string $format, string $dataset, string $operation, int $mib, int $bytes = 0): array
{
    return ['library' => $library, 'version' => '1', 'format' => $format, 'dataset' => $dataset, 'operation' => $operation, 'rss_net' => $mib * MIB + $bytes, 'temp' => null];
}

/** @return array<string, mixed> */
function time_line(string $library, string $format, string $dataset, string $operation, float $median): array
{
    return ['library' => $library, 'version' => '1', 'format' => $format, 'dataset' => $dataset, 'operation' => $operation, 'rss_net' => null, 'median' => $median, 'repetitions' => array_fill(0, 5, $median), 'temp' => 0];
}

$passed = [];

// L exactly 8 MiB above S passes.
[$output] = report([memory('cellstream', 'csv', 'S', 'read', 1), memory('cellstream', 'csv', 'L', 'read', 9)]);
$passed[] = check('flatness at the limit', true, in_array('PASS csv read (a) L ≤ S + 8 MiB: 9.00 MiB, 1.00 MiB', $output, true));

// A byte more fails; a threshold without its measures is missing.
[$output, $status] = report([memory('cellstream', 'xlsx', 'wide-1K', 'write', 2), memory('cellstream', 'xlsx', 'wide-5K', 'write', 10, 1)]);
$passed[] = check('flatness over the limit', true, in_array('FAIL xlsx write (a) wide-5K ≤ wide-1K + 8 MiB: 10.00 MiB, 2.00 MiB', $output, true));
$passed[] = check('flatness missing', true, in_array('MISSING xls read (a) full-3 ≤ S + 8 MiB', $output, true));
$passed[] = check('exit on a failure', 1, $status);

// (b): the default budget of 64 MiB + 32 MiB, on every dataset but the wide ones.
[$output] = report([memory('cellstream', 'ods', 'sheets', 'read', 96), memory('cellstream', 'ods', 'styled-M', 'read', 96, 1), memory('cellstream', 'ods', 'wide-5K', 'read', 200)]);
$passed[] = check('ceiling at the limit', true, in_array('PASS ods read (b) sheets ≤ 96 MiB: 96.00 MiB', $output, true));
$passed[] = check('ceiling over the limit', true, in_array('FAIL ods read (b) styled-M ≤ 96 MiB: 96.00 MiB', $output, true));
$passed[] = check('ceiling missing', true, in_array('MISSING xls write (b) empty-styled ≤ 96 MiB', $output, true));
$passed[] = check('no ceiling on wide Sheets', [], preg_grep('{\(b\) wide}', $output));

// Editing has the thresholds of memory on S, M and L of xlsx and ods, and on S and L of xls.
[$output] = report([memory('cellstream', 'xlsx', 'S', 'append', 1), memory('cellstream', 'xlsx', 'L', 'append', 9, 1), memory('cellstream', 'xlsx', 'M', 'edit', 96)]);
$passed[] = check('append over the limit', true, in_array('FAIL xlsx append (a) L ≤ S + 8 MiB: 9.00 MiB, 1.00 MiB', $output, true));
$passed[] = check('edit ceiling', true, in_array('PASS xlsx edit (b) M ≤ 96 MiB: 96.00 MiB', $output, true));
$passed[] = check('no editing time', [], preg_grep('{(edit|append) time}', $output));

// Time: the median on M no slower than OpenSpout and fgetcsv, on L of xls
// faster than PhpSpreadsheet. The memory line of the same measure does not count.
[$output] = report([
    time_line('cellstream', 'xlsx', 'M', 'read', 1.5),
    time_line('openspout', 'xlsx', 'M', 'read', 1.5),
    memory('cellstream', 'xlsx', 'M', 'read', 50),
    time_line('cellstream', 'xls', 'L', 'write', 2),
    time_line('phpspreadsheet', 'xls', 'L', 'write', 2),
]);
$passed[] = check('time at the limit', true, in_array('PASS xlsx read time M cellstream ≤ openspout: 1.500 s, 1.500 s', $output, true));
$passed[] = check('xls time not faster', true, in_array('FAIL xls write time L cellstream < phpspreadsheet: 2.000 s, 2.000 s', $output, true));
$passed[] = check('time missing', true, in_array('MISSING csv write time M cellstream ≤ fgetcsv', $output, true));

// A later line without a measure, failed or over, takes away the older value
// of the same measure: a time line the time only, a memory line the memory only.
$older = [
    memory('cellstream', 'xlsx', 'S', 'read', 1),
    time_line('cellstream', 'xlsx', 'M', 'read', 1),
    time_line('openspout', 'xlsx', 'M', 'read', 2),
    memory('cellstream', 'xlsx', 'S', 'write', 1),
    time_line('cellstream', 'xlsx', 'S', 'write', 1),
];
$failedTime = ['rss_net' => null, 'median' => null, 'failed' => true] + time_line('openspout', 'xlsx', 'M', 'read', 2);
[$output] = report($older, [$failedTime]);
$passed[] = check('failed time', true, in_array('MISSING xlsx read time M cellstream ≤ openspout', $output, true));
$overMemory = ['rss_net' => null, 'over' => 8 << 30] + memory('cellstream', 'xlsx', 'S', 'read', 1);
[$output] = report($older, [$overMemory]);
$passed[] = check('over memory', true, in_array('MISSING xlsx read (b) S ≤ 96 MiB', $output, true));
$passed[] = check('over memory keeps the time', true, in_array('PASS xlsx read time M cellstream ≤ openspout: 1.000 s, 2.000 s', $output, true));
// The time line of S write, rss_net null, leaves the memory of S write.
[$output] = report($older, [time_line('cellstream', 'xlsx', 'S', 'write', 3)]);
$passed[] = check('a time keeps the memory', true, in_array('PASS xlsx write (b) S ≤ 96 MiB: 1.00 MiB', $output, true));

// A line of the private memory, also without value, takes away neither the
// memory nor the time of the same measure.
$private = fn(string $operation) => ['library' => 'cellstream', 'version' => null, 'format' => 'xlsx', 'dataset' => 'S', 'operation' => $operation, 'private_net' => null, 'failed' => true, 'processes' => 20];
[$output] = report($older, [$private('write'), $private('read')]);
$passed[] = check('private keeps the memory', true, in_array('PASS xlsx read (b) S ≤ 96 MiB: 1.00 MiB', $output, true));
[$output] = report($older, [['dataset' => 'M'] + $private('read')]);
$passed[] = check('private keeps the time', true, in_array('PASS xlsx read time M cellstream ≤ openspout: 1.000 s, 2.000 s', $output, true));

// Every measure of the catalog, each 1 MiB and cellstream twice as fast, in
// a later file than a failing line of the same measure: every threshold
// passes and the report exits 0.
$all = [];
foreach (Libraries::all() as $name => $library) {
    foreach ($library->formats() as $format) {
        foreach (Dataset::catalog($format) as $dataset) {
            $editing = in_array($format, Dataset::EDITABLE, true) && in_array($dataset->name, Dataset::EDITED, true);
            foreach (['write', 'read', ...($editing ? ['edit', 'append'] : [])] as $operation) {
                $all[] = memory($name, $format, $dataset->name, $operation, 1);
                $all[] = time_line($name, $format, $dataset->name, $operation, $name === 'cellstream' ? 1.25 : 2.5);
            }
        }
    }
}
[$output, $status] = report([memory('cellstream', 'csv', 'S', 'read', 200)], $all);
$passed[] = check('all passed', [], array_values(preg_grep('{^PASS }', $output, PREG_GREP_INVERT) ?: []));
$passed[] = check('exit when all passed', 0, $status);
// Per operation: csv 3 (a) + 6 (b) + time, xlsx and ods 5 + 11 + 1 each, xls 6 + 10 + 1;
// edit and append of xlsx and ods 1 (a) + 3 (b) each, of xls 1 (a) + 2 (b).
$passed[] = check('lines when all passed', 2 * (10 + 17 + 17 + 17 + 4 + 4 + 3), count($output));

// --only chooses the thresholds that decide: the others are printed if they
// are measured, as informative, and are never missing.
$times = [];
foreach (['xlsx', 'ods'] as $format) {
    foreach (['write', 'read'] as $operation) {
        $times[] = time_line('cellstream', $format, 'M', $operation, 1);
        $times[] = time_line('openspout', $format, 'M', $operation, 2);
    }
}
$slowCsv = [time_line('cellstream', 'csv', 'M', 'write', 2), time_line('fgetcsv', 'csv', 'M', 'write', 1)];
$passed[] = check('only', [[
    'FAIL csv write time M cellstream ≤ fgetcsv: 2.000 s, 1.000 s (informative)',
    'PASS xlsx write time M cellstream ≤ openspout: 1.000 s, 2.000 s',
    'PASS xlsx read time M cellstream ≤ openspout: 1.000 s, 2.000 s',
    'PASS ods write time M cellstream ≤ openspout: 1.000 s, 2.000 s',
    'PASS ods read time M cellstream ≤ openspout: 1.000 s, 2.000 s',
], 0], report([...$slowCsv, ...$times], only: '^(xlsx|ods) .* time '));
[, $status] = report([...$slowCsv, ...$times], only: '^(csv|xlsx|ods) .* time ');
$passed[] = check('exit on a chosen failure', 1, $status);
[$output, $status] = report($times, only: '^(xlsx|ods|xls) .* time ');
$passed[] = check('chosen and missing', true, in_array('MISSING xls read time L cellstream < phpspreadsheet', $output, true));
$passed[] = check('exit on a chosen missing', 1, $status);
[, $status] = report($times, only: 'nothing');
$passed[] = check('exit when nothing is chosen', 1, $status);

exit(in_array(false, $passed, true) ? 1 : 0);
