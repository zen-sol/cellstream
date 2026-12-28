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
 * @return array{rss: int, version: ?string}|'failed'|'timeout'|null null when
 *     PHP stopped it at its memory_limit; 'failed' and 'timeout' only for a
 *     competitor
 */
function measure(string $extension, array $arguments): array|string|null
{
    $command = measure_command($extension, $arguments);
    $limited = $arguments[0] === 'phpspreadsheet';
    if ($limited) {
        // Its DOM of an ods is outside memory_limit: past the same size Linux kills the process.
        $command = ['systemd-run', '--user', '--scope', '--quiet', '-p', 'MemoryMax=' . PHPSPREADSHEET_LIMIT . 'G', '-p', 'MemorySwapMax=0', ...$command];
    }
    $start = hrtime(true);
    $process = proc_open($command, [1 => ['pipe', 'w']], $pipes);
    if ($process === false) {
        throw new RuntimeException('cannot start measure.php ' . implode(' ', $arguments));
    }
    $output = (string) stream_get_contents($pipes[1]);
    $status = proc_close($process);
    if ($status !== 0) {
        $competitor = !in_array($arguments[0], ['baseline', 'cellstream'], true);
        // Before the memory limit: under systemd-run its kill looks like this one.
        if ($competitor && timed_out($start)) {
            return 'timeout';
        }
        // A fatal error of PHP is 255, any other status without output the kill.
        if (str_contains($output, 'Allowed memory size of') || ($limited && $status !== 255 && $output === '')) {
            return null;
        }
        if ($competitor) {
            return 'failed';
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
    if (is_string($result)) {
        append($out, $measure, null, ['rss_net' => null, ...no_measure($result), 'temp' => null]);
        continue;
    }
    // The temporary space is measured by the time runner.
    append($out, $measure, $result['version'], ['rss_net' => $result['rss'] - $baseline, 'temp' => null]);
}
