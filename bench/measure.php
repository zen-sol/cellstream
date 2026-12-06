<?php

// One measure of the memory runner (§11), in a process of its own:
//
//   measure.php LIBRARY FORMAT DATASET write|read PATH
//   measure.php baseline
//
// It prints a JSON object: the peak RSS of the process in bytes, from
// ru_maxrss, and the version of the library. The baseline does nothing, so
// its peak is the one of PHP with the extension loaded.

declare(strict_types=1);

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

$version = null;
if (($argv[1] ?? '') !== 'baseline') {
    require __DIR__ . '/vendor/autoload.php';
    [, $name, $format, $name_of_dataset, $operation, $path] = $argv + array_fill(0, 6, '');
    $library = Libraries::all()[$name];
    $datasets = array_filter(Dataset::catalog($format), fn(Dataset $d) => $d->name === $name_of_dataset);
    $dataset = reset($datasets) ?: throw new InvalidArgumentException("no dataset $name_of_dataset for $format");
    match ($operation) {
        'write' => $library->write($dataset, $format, $path),
        'read' => $library->read($format, $path),
        default => throw new InvalidArgumentException("unknown operation $operation"),
    };
    $version = $library->version();
}
// ru_maxrss is in KiB on Linux.
$usage = getrusage();
assert(is_array($usage) && is_int($usage['ru_maxrss']));
echo json_encode(['rss' => $usage['ru_maxrss'] * 1024, 'version' => $version], JSON_THROW_ON_ERROR), "\n";
