<?php

// One measure of the runners of §11, in a process of its own:
//
//   measure.php LIBRARY FORMAT DATASET write|read PATH [time]
//   measure.php baseline
//
// It prints a JSON object: the peak RSS of the process in bytes, from
// ru_maxrss, and the version of the library. The baseline does nothing, so
// its peak is the one of PHP with the extension loaded.
//
// With `time` it runs the operation 1 + 5 times and prints "warm" on a line
// of its own after the first, the warm-up, then the JSON object with the 5
// times in seconds as "repetitions". After every run, out of the clock, the
// library reads the file again and it must have a Value per Cell of the
// dataset.

declare(strict_types=1);

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

$version = null;
$times = [];
if (($argv[1] ?? '') !== 'baseline') {
    require __DIR__ . '/vendor/autoload.php';
    [, $name, $format, $name_of_dataset, $operation, $path, $mode] = $argv + array_fill(0, 7, '');
    $library = Libraries::all()[$name];
    $datasets = array_filter(Dataset::catalog($format), fn(Dataset $d) => $d->name === $name_of_dataset);
    $dataset = reset($datasets) ?: throw new InvalidArgumentException("no dataset $name_of_dataset for $format");
    $runs = $mode === 'time' ? 6 : 1;
    for ($run = 0; $run < $runs; $run++) {
        $start = hrtime(true);
        match ($operation) {
            'write' => $library->write($dataset, $format, $path),
            'read' => $library->read($format, $path),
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
        $values = $library->read($format, $path);
        if ($values !== $dataset->rows * $dataset->columns * $dataset->sheets) {
            throw new UnexpectedValueException("$path has $values Values");
        }
    }
    $version = $library->version();
}
// ru_maxrss is in KiB on Linux.
$usage = getrusage();
assert(is_array($usage) && is_int($usage['ru_maxrss']));
echo json_encode(['rss' => $usage['ru_maxrss'] * 1024, 'version' => $version, 'repetitions' => $times], JSON_THROW_ON_ERROR), "\n";
