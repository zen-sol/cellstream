<?php

// What the memory and time runners of §11 share: the options, the measures of
// the catalog, the files the reads start from, the JSONL lines.

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\EditingLibrary;
use CellStream\Bench\Libraries;

/** The memory_limit of PhpSpreadsheet, in GiB: the machine must hold it. */
const PHPSPREADSHEET_LIMIT = 8;

/**
 * The seconds a measure of a competitor may take, its runs and checks
 * together: 15 minutes, or BENCH_TIMEOUT for the tests. cellstream has no
 * limit, a slowdown of its own must show.
 */
function time_limit(): int
{
    return (int) (getenv('BENCH_TIMEOUT') ?: 900);
}

/** Whether a process that died, started at hrtime $start, met time_limit(). */
function timed_out(int|float $start): bool
{
    return (hrtime(true) - $start) / 1e9 >= time_limit();
}

/**
 * The field of a line without measure, for $why 'failed' or 'timeout'.
 *
 * @return array<string, bool|int>
 */
function no_measure(string $why): array
{
    return $why === 'timeout' ? ['timeout' => time_limit()] : ['failed' => true];
}

/**
 * --extension, --out and --only of a runner, or the usage and exit 2.
 *
 * @return array{string, string, string}
 */
function options(string $script): array
{
    $options = getopt('', ['extension:', 'out:', 'only:']);
    $extension = $options['extension'] ?? null;
    $out = $options['out'] ?? null;
    $only = $options['only'] ?? '';
    if (!is_string($extension) || !is_string($out) || !is_string($only)) {
        fwrite(STDERR, "usage: $script --extension=PATH --out=OUT [--only=REGEX]\n");
        exit(2);
    }
    return [$extension, $out, $only];
}

/**
 * The command of measure.php in a new process.
 *
 * @param list<string> $arguments
 * @return list<string>
 */
function measure_command(string $extension, array $arguments): array
{
    $limit = $arguments[0] === 'phpspreadsheet' ? PHPSPREADSHEET_LIMIT . 'G' : '-1';
    return [PHP_BINARY, '-d', "extension=$extension", '-d', "memory_limit=$limit", '-d', 'display_errors=1', __DIR__ . '/measure.php', ...$arguments];
}

/**
 * Every measure whose "library format dataset operation" matches $only and
 * $among, as the arguments of measure.php. A read starts from the file cellstream
 * writes once in data/; a write goes to data/ too, out of the temporary
 * directory whose space the time runner measures, and is deleted after. So
 * do `edit` and `append`, in xlsx and ods on S, M and L: the file edited is the one
 * of the dataset, the file appended to is the one of S.
 * PhpSpreadsheet holds every Cell: of the datasets past the 2 million Cells
 * of M it runs L only, which the memory runner stops at PHPSPREADSHEET_LIMIT.
 *
 * @return Generator<int, list<string>>
 */
function measures(string $extension, string $only, string $among = ''): Generator
{
    foreach (Libraries::all() as $name => $library) {
        foreach ($library->formats() as $format) {
            foreach (Dataset::catalog($format) as $dataset) {
                if ($name === 'phpspreadsheet' && $dataset->name !== 'L' && $dataset->rows * $dataset->columns * $dataset->sheets > 2_000_000) {
                    continue;
                }
                $editing = $library instanceof EditingLibrary && in_array($format, Dataset::EDITABLE, true) && in_array($dataset->name, Dataset::EDITED, true);
                foreach (['write', 'read', ...($editing ? ['edit', 'append'] : [])] as $operation) {
                    $key = "$name $format $dataset->name $operation";
                    if (preg_match('{' . $only . '}', $key) !== 1 || preg_match('{' . $among . '}', $key) !== 1) {
                        continue;
                    }
                    @mkdir(__DIR__ . '/data');
                    $path = __DIR__ . "/data/written-" . getmypid() . ".$format";
                    if ($operation === 'read') {
                        $path = written($extension, $format, $dataset->name);
                    } elseif ($operation !== 'write') {
                        written($extension, $format, $operation === 'edit' ? $dataset->name : 'S');
                    }
                    fwrite(STDERR, "$name $format $dataset->name $operation\n");
                    yield [$name, $format, $dataset->name, $operation, $path];
                    // A write stopped at the memory limit may leave no file.
                    if ($operation !== 'read' && file_exists($path)) {
                        unlink($path);
                    }
                }
            }
        }
    }
}

/** The file of a dataset in data/, which cellstream writes when it is missing. */
function written(string $extension, string $format, string $dataset): string
{
    $path = __DIR__ . "/data/$dataset.$format";
    if (!file_exists($path)) {
        $write = measure_command($extension, ['cellstream', $format, $dataset, 'write', "$path.part"]);
        if (proc_close(proc_open($write, [1 => ['file', '/dev/null', 'w']], $pipes) ?: throw new RuntimeException("cannot write $path")) !== 0) {
            throw new RuntimeException("cannot write $path");
        }
        rename("$path.part", $path);
    }
    return $path;
}

/**
 * Appends the line of a measure to $out, as soon as it is taken.
 *
 * @param list<string> $measure the arguments of measure.php
 * @param array<string, mixed> $fields
 */
function append(string $out, array $measure, ?string $version, array $fields): void
{
    [$library, $format, $dataset, $operation] = $measure;
    $line = ['library' => $library, 'version' => $version, 'format' => $format, 'dataset' => $dataset, 'operation' => $operation, ...$fields];
    file_put_contents($out, json_encode($line, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES) . "\n", FILE_APPEND);
}
