<?php

// The memory runner of §11: the catalog of the datasets for each File
// Format, the files each library writes and what its read touches, and the
// JSONL lines of a run. Run by scripts/bench with the extension loaded and
// its path as the argument; exits 1 on a failure.

declare(strict_types=1);

require __DIR__ . '/../runner.php';
require __DIR__ . '/helpers.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\EditingLibrary;
use CellStream\Bench\Libraries;
use CellStream\Bench\Library;

use function CellStream\Bench\Tests\check;
use function CellStream\Bench\Tests\digest;
use function CellStream\Bench\Tests\run_runner;

$passed = [];

/**
 * The catalog of a File Format, a line per dataset: name, rows, columns and
 * Sheets, then the variants.
 *
 * @return list<string>
 */
function catalog(string $format): array
{
    return array_map(
        fn(Dataset $d) => sprintf('%s %dx%dx%d', $d->name, $d->rows, $d->columns, $d->sheets)
            . ($d->pool ? ' pool' : '') . ($d->styled ? ' styled' : '')
            . ($d->emptyRows > 0 ? " +{$d->emptyRows} empty" : ''),
        Dataset::catalog($format),
    );
}

$sizes = fn(string $name, int $s, ?int $m, int $l, string $variant = '') => array_values(array_filter([
    "$name-S {$s}x20x1$variant",
    $m === null ? null : "$name-M {$m}x20x1$variant",
    "$name-L {$l}x20x1$variant",
]));
$big = [
    'S 1000x20x1', 'M 100000x20x1', 'L 1048576x20x1',
    'wide-1K 1000x16384x1', 'wide-5K 5000x16384x1',
    ...$sizes('pool', 1000, 100_000, 1_048_576, ' pool'),
];
$passed[] = check('catalog xlsx', [
    ...$big,
    ...$sizes('styled', 1000, 100_000, 1_048_576, ' styled'),
    'empty-styled 30x20x1 +1048546 empty',
    'sheets 100000x20x10',
], catalog('xlsx'));
$passed[] = check('catalog ods', catalog('xlsx'), catalog('ods'));
$passed[] = check('catalog csv', $big, catalog('csv'));
$passed[] = check('catalog xls', [
    'S 1000x20x1', 'L 65536x20x1',
    ...$sizes('pool', 1000, null, 65_536, ' pool'),
    ...$sizes('styled', 1000, null, 65_536, ' styled'),
    'empty-styled 30x20x1 +65506 empty',
    'sheets 65536x20x10',
    'full 65536x256x1', 'full-3 65536x256x3 pool',
], catalog('xls'));

/**
 * The rows of every Sheet of a Workbook as the generator gives them, read
 * by the extension and not by the adapter: a number as a float, a Style as
 * its index from bold, the fill and the format, the types of a csv inferred.
 *
 * @return \Generator<int, array{list<int|float|string|bool|DateTimeImmutable>, list<int>}>
 */
function reread(string $path, string $format, bool $styled): \Generator
{
    $csv = new CellStream\CsvOptions(inferTypes: true);
    foreach (CellStream\Reader::open($path, CellStream\Format::from($format), csv: $csv)->sheets() as $sheet) {
        foreach ($sheet->cells() as $cells) {
            $values = [];
            $styles = [];
            foreach ($cells as $cell) {
                assert($cell instanceof CellStream\Cell);
                $value = $cell->value;
                assert(is_int($value) || is_float($value) || is_string($value) || is_bool($value) || $value instanceof DateTimeImmutable);
                $values[] = is_int($value) ? (float) $value : $value;
                $style = $cell->style;
                if ($styled) {
                    $styles[] = ($style?->font?->bold ? 1 : 0) + ($style?->fill !== null ? 2 : 0) + ($style?->numberFormat === '0.00' ? 4 : 0);
                }
            }
            if ($values !== []) {
                yield [$values, $styles];
            }
        }
    }
}

/**
 * The rows the generator gives for every Sheet of a dataset, a number as a
 * float. In xls, xlsx and ods a date with the format 0.00 is its serial
 * number (§5.1, §9.3: the date format is the default only without a Number
 * Format). $bits are the bits of the Style indexes the library can write.
 *
 * @return \Generator<int, array{list<int|float|string|bool|DateTimeImmutable>, list<int>}>
 */
function expected(Dataset $dataset, string $format, int $bits = 7): \Generator
{
    $serial = $format !== 'csv';
    for ($sheet = 0; $sheet < $dataset->sheets; $sheet++) {
        foreach ($dataset->generate() as [$values, $styles]) {
            foreach ($values as $i => $value) {
                if (is_int($value)) {
                    $values[$i] = (float) $value;
                } elseif ($value instanceof DateTimeImmutable && $serial && (($styles[$i] ?? 0) & $bits & 4)) {
                    $values[$i] = $value->getTimestamp() / 86_400 + 25_569.0;
                }
            }
            yield [$values, array_map(fn(int $style) => $style & $bits, $styles)];
        }
    }
}

$passed[] = check('libraries', ['cellstream' => ['csv', 'xls', 'xlsx', 'ods'], 'openspout' => ['csv', 'xlsx', 'ods'], 'fgetcsv' => ['csv'], 'phpspreadsheet' => ['csv', 'xls', 'xlsx', 'ods']], array_map(fn(Library $l) => $l->formats(), Libraries::all()));
$path = tempnam(sys_get_temp_dir(), 'bench');
// OpenSpout has no number formats in ods (§11).
foreach (Libraries::all() as $name => $library) {
    foreach ($library->formats() as $format) {
        $styled = $format !== 'csv';
        $small = [
            new Dataset('plain', 40, 7, $styled ? 2 : 1, styled: $styled),
            new Dataset('pool', 40, 7, pool: true),
            ...($styled ? [new Dataset('empty', 30, 7, emptyRows: 5)] : []),
        ];
        foreach ($small as $dataset) {
            $library->write($dataset, $format, $path);
            $passed[] = check("$name read $format $dataset->name", $dataset->rows * $dataset->columns * $dataset->sheets, $library->read($format, $path));
            $passed[] = check("$name write $format $dataset->name", digest(expected($dataset, $format, $name === 'openspout' && $format === 'ods' ? 3 : 7)), digest(reread($path, $format, $dataset->styled)));
        }
    }
}
unlink($path);

// Editing: the String of C1 changed, then the rows of S again at the end.
$path = tempnam(sys_get_temp_dir(), 'bench');
$saved = tempnam(sys_get_temp_dir(), 'bench');
$before = new Dataset('plain', 40, 7);
foreach (Libraries::all() as $name => $library) {
    if (!$library instanceof EditingLibrary) {
        continue;
    }
    foreach (Dataset::EDITABLE as $format) {
        // PhpSpreadsheet takes the format of what it saves from the extension.
        $target = "$saved.$format";
        Libraries::all()['cellstream']->write($before, $format, $path);
        $rows = iterator_to_array(expected($before, $format), false);
        $library->edit($path, $target);
        [$values, $styles] = $rows[0];
        $changed = [[array_values(array_replace($values, [2 => 'changed'])), $styles], ...array_slice($rows, 1)];
        $passed[] = check("$name edit $format", digest($changed), digest(reread($target, $format, false)));
        $library->append(new Dataset('plain', 5, 7), $path, $target);
        $added = array_slice($rows, 0, 5);
        $passed[] = check("$name append $format", digest([...$rows, ...$added]), digest(reread($target, $format, false)));
        unlink($target);
    }
}
unlink($path);
unlink($saved);
$passed[] = check('rows appended to L', [1_047_576, 1_048_576], [Dataset::named('xlsx', 'L')->appended('xlsx')->rows, Dataset::named('xlsx', 'L')->afterAppend('xlsx')->rows]);
$passed[] = check('rows appended to L in xls', [64_536, 65_536], [Dataset::named('xls', 'L')->appended('xls')->rows, Dataset::named('xls', 'L')->afterAppend('xls')->rows]);
[$status, $lines] = run_runner('memory.php', $argv[1], '^cellstream xlsx S ', [2 => ['file', '/dev/null', 'w']]);
$passed[] = check('editing runner exit', 0, $status);
$passed[] = check('editing runner lines', ['write', 'read', 'edit', 'append'], array_column($lines, 'operation'));

// A measure fails when the file has not a Value per Cell of the dataset: here
// the read of S finds the 40 rows of a smaller csv.
$path = tempnam(sys_get_temp_dir(), 'bench');
Libraries::all()['cellstream']->write(new Dataset('small', 40, 20), 'csv', $path);
$measure = proc_open(measure_command($argv[1], ['cellstream', 'csv', 'S', 'read', $path]), [1 => ['file', '/dev/null', 'w'], 2 => ['file', '/dev/null', 'w']], $pipes);
$passed[] = check('measure of a short file', 255, proc_close($measure ?: throw new RuntimeException('cannot start measure.php')));
unlink($path);

// A run of the runner: a line per measure, the RSS net of the baseline.
[$status, $lines] = run_runner('memory.php', $argv[1], '^cellstream csv S ');
$passed[] = check('runner exit', 0, $status);
$passed[] = check('runner lines', ['write', 'read'], array_column($lines, 'operation'));
foreach ($lines as $line) {
    assert(is_array($line));
    $passed[] = check('runner rss', true, is_int($line['rss_net']) && $line['rss_net'] > 0);
    unset($line['rss_net'], $line['operation']);
    $passed[] = check('runner line', ['library' => 'cellstream', 'version' => phpversion('cellstream'), 'format' => 'csv', 'dataset' => 'S', 'temp' => null], $line);
}

// A competitor that fails leaves a line without measure and the run goes on;
// cellstream stops it. Both runners read the short data/S.csv.
$short = __DIR__ . '/../data/S.csv';
foreach (['memory.php', 'time.php'] as $runner) {
    Libraries::all()['cellstream']->write(new Dataset('small', 40, 20), 'csv', $short);
    [$status, $lines] = run_runner($runner, $argv[1], '^(openspout|fgetcsv) csv S read$', [2 => ['file', '/dev/null', 'w']]);
    $passed[] = check("$runner failed exit", 0, $status);
    $passed[] = check("$runner failed lines", ['openspout', 'fgetcsv'], array_column($lines, 'library'));
    foreach ($lines as $line) {
        assert(is_array($line));
        unset($line['library']);
        $none = ['rss_net' => null, ...($runner === 'time.php' ? ['median' => null] : []), 'failed' => true, 'temp' => null];
        $passed[] = check("$runner failed line", ['version' => null, 'format' => 'csv', 'dataset' => 'S', 'operation' => 'read', ...$none], $line);
    }
    [$status, $lines] = run_runner($runner, $argv[1], '^cellstream csv S read$', [2 => ['file', '/dev/null', 'w']]);
    $passed[] = check("$runner cellstream failure", [255, []], [$status, $lines]);
}
// The runners write it again when it is missing.
unlink($short);

// A competitor past the limit of time leaves a line with the limit and no
// measure, also under systemd-run, where memory.php reads a kill as the
// memory limit. cellstream has no limit: its 6 runs on M pass the second.
putenv('BENCH_TIMEOUT=1');
foreach (['memory.php', 'time.php'] as $runner) {
    [$status, $lines] = run_runner($runner, $argv[1], '^(openspout|phpspreadsheet) xlsx M write$', [2 => ['file', '/dev/null', 'w']]);
    $passed[] = check("$runner timeout exit", 0, $status);
    $passed[] = check("$runner timeout lines", ['openspout', 'phpspreadsheet'], array_column($lines, 'library'));
    foreach ($lines as $line) {
        assert(is_array($line));
        unset($line['library']);
        $none = ['rss_net' => null, ...($runner === 'time.php' ? ['median' => null] : []), 'timeout' => 1, 'temp' => null];
        $passed[] = check("$runner timeout line", ['version' => null, 'format' => 'xlsx', 'dataset' => 'M', 'operation' => 'write', ...$none], $line);
    }
}
[$status, $lines] = run_runner('time.php', $argv[1], '^cellstream xlsx M write$', [2 => ['file', '/dev/null', 'w']]);
$passed[] = check('no timeout for cellstream', [0, true], [$status, is_array($lines[0] ?? null) && is_float($lines[0]['median'] ?? null)]);
putenv('BENCH_TIMEOUT');

exit(in_array(false, $passed, true) ? 1 : 0);
