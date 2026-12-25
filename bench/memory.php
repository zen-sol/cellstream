<?php

// The memory runner of §11: every library, File Format, dataset and
// operation in a PHP process of its own, the peak RSS net of the baseline
// (an empty script with the extension loaded), a JSONL line per measure
// appended to OUT as soon as it is taken. Run by `scripts/bench memory`.
//
//   memory.php --extension=PATH --out=OUT [--only=REGEX]
//
// --only keeps the measures whose "library format dataset operation"
// matches REGEX. The reads use the files cellstream writes once in data/.

declare(strict_types=1);

require __DIR__ . '/runner.php';

[$extension, $out, $only] = options('memory.php');

/**
 * Runs measure.php in a new process.
 *
 * @param list<string> $arguments
 * @return ?array{rss: int, version: ?string} null when PHP stopped it at its memory_limit
 */
function measure(string $extension, array $arguments): ?array
{
    $process = proc_open(measure_command($extension, $arguments), [1 => ['pipe', 'w']], $pipes);
    if ($process === false) {
        throw new RuntimeException('cannot start measure.php ' . implode(' ', $arguments));
    }
    $output = (string) stream_get_contents($pipes[1]);
    if (proc_close($process) !== 0) {
        if (str_contains($output, 'Allowed memory size of')) {
            return null;
        }
        throw new RuntimeException('failed: ' . implode(' ', $arguments));
    }
    $result = json_decode($output, true, flags: JSON_THROW_ON_ERROR);
    assert(is_array($result) && is_int($result['rss']) && (is_string($result['version']) || $result['version'] === null));
    return ['rss' => $result['rss'], 'version' => $result['version']];
}

$baseline = measure($extension, ['baseline'])['rss'] ?? throw new RuntimeException('the baseline has no memory');
foreach (measures($extension, $only) as $measure) {
    $result = measure($extension, $measure);
    if ($result === null) {
        append($out, $measure, null, ['rss_net' => null, 'over' => PHPSPREADSHEET_LIMIT << 30, 'temp' => null]);
        continue;
    }
    // The temporary space is measured by the time runner.
    append($out, $measure, $result['version'], ['rss_net' => $result['rss'] - $baseline, 'temp' => null]);
}
