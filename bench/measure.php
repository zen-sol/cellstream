<?php

// One measure of the runners of §11, in a process of its own:
//
//   measure.php LIBRARY FORMAT DATASET write|read|edit|append PATH [time]
//   measure.php baseline
//
// It prints a JSON object: the peak RSS of the process in bytes, from
// ru_maxrss, and the version of the library. The baseline does nothing, so
// its peak is the one of PHP with the extension loaded.
//
// With `time` it runs the operation 1 + 5 times and prints "warm" on a line
// of its own after the first, the warm-up, then the JSON object with the 5
// times in seconds as "repetitions".
//
// `edit` and `append` write PATH from the file of the dataset, or of S, that
// is beside it.
//
// The file must have a Value per Cell of the dataset, checked out of the
// clock and of the measure: a read uses its own count, at every run; a write
// is read back once by the library, after the last run and after ru_maxrss
// is read.

declare(strict_types=1);

use CellStream\Bench\Dataset;
use CellStream\Bench\EditingLibrary;
use CellStream\Bench\Libraries;
use CellStream\Bench\Library;

$version = null;
$times = [];
$values = null;
$rss = null;
if (($argv[1] ?? '') !== 'baseline') {
    require __DIR__ . '/vendor/autoload.php';
    [, $name, $format, $datasetName, $operation, $path, $mode] = $argv + array_fill(0, 7, '');
    if ($name !== 'cellstream') {
        // SIGALRM keeps its default and kills the process: no `timeout` in
        // front of PHP, whose /proc/PID/fd time.php reads.
        require_once __DIR__ . '/runner.php';
        pcntl_alarm(time_limit());
    }
    $library = Libraries::all()[$name];
    $dataset = Dataset::named($format, $datasetName);
    $runs = $mode === 'time' ? 6 : 1;
    for ($run = 0; $run < $runs; $run++) {
        $start = hrtime(true);
        match ($operation) {
            'write' => $library->write($dataset, $format, $path),
            'read' => $values = $library->read($format, $path),
            'edit' => editing($library)->edit(dirname($path) . "/$datasetName.$format", $path),
            'append' => editing($library)->append($dataset->appended($format), dirname($path) . "/S.$format", $path),
            default => throw new InvalidArgumentException("unknown operation $operation"),
        };
        $time = (hrtime(true) - $start) / 1e9;
        if ($mode !== 'time') {
            break;
        }
        if ($run === 0) {
            echo "warm\n";
            flush();
        } else {
            $times[] = $time;
        }
        // A read has its own count at every run; a write is read back once, below.
        if ($values !== null) {
            $dataset->check($path, $values);
        }
    }
    if ($mode !== 'time') {
        $rss = rss();
    }
    $expected = $operation === 'append' ? $dataset->afterAppend($format) : $dataset;
    $expected->check($path, $values ?? $library->read($format, $path));
    $version = $library->version();
}
echo json_encode(['rss' => $rss ?? rss(), 'version' => $version, 'repetitions' => $times], JSON_THROW_ON_ERROR), "\n";

function editing(Library $library): EditingLibrary
{
    return $library instanceof EditingLibrary ? $library : throw new InvalidArgumentException($library->name() . ' does not edit');
}

/** The peak RSS of the process in bytes: ru_maxrss is in KiB on Linux. */
function rss(): int
{
    $usage = getrusage();
    assert(is_array($usage) && is_int($usage['ru_maxrss']));
    return $usage['ru_maxrss'] * 1024;
}
