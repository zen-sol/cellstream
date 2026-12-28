<?php

// The time runner of §11: every library, File Format, dataset and operation
// in a PHP process of its own, 1 warm-up and 5 repetitions timed from PHP,
// their median, and the peak temporary space of the warm-up; a JSONL line
// per measure appended to OUT as soon as it is taken. Run by
// `scripts/bench time`, on Linux (it reads /proc).
//
//   time.php --extension=PATH --out=OUT [--only=REGEX]
//
// --only keeps the measures whose "library format dataset operation"
// matches REGEX. The reads use the files cellstream writes once in data/.

declare(strict_types=1);

require __DIR__ . '/runner.php';

[$extension, $out, $only] = options('time.php');

/**
 * The bytes of the files process $pid holds open in $dir, deleted ones
 * included: the temporary files of cellstream have no name. The standard
 * streams are inherited, never its own files: under scripts/check stderr is
 * a log in /tmp.
 */
function temporary_space(int $pid, string $dir): int
{
    clearstatcache();
    $bytes = 0;
    foreach (@scandir("/proc/$pid/fd") ?: [] as $fd) {
        if (in_array($fd, ['.', '..', '0', '1', '2'], true)) {
            continue;
        }
        $target = @readlink("/proc/$pid/fd/$fd");
        if (is_string($target) && str_starts_with($target, "$dir/")) {
            $bytes += (int) @filesize("/proc/$pid/fd/$fd");
        }
    }
    return $bytes;
}

$dir = realpath(sys_get_temp_dir()) ?: throw new RuntimeException('no temporary directory');
foreach (measures($extension, $only) as $measure) {
    // Six runs to the memory limit of a dataset it cannot hold; the L of xls fits.
    if ([$measure[0], $measure[2]] === ['phpspreadsheet', 'L'] && $measure[1] !== 'xls') {
        continue;
    }
    $start = hrtime(true);
    $process = proc_open(measure_command($extension, [...$measure, 'time']), [1 => ['pipe', 'w']], $pipes);
    if ($process === false) {
        throw new RuntimeException('cannot start measure.php ' . implode(' ', $measure));
    }
    $pid = proc_get_status($process)['pid'];
    // Polled every millisecond during the warm-up only, not to slow the repetitions.
    stream_set_blocking($pipes[1], false);
    $output = '';
    $temp = 0;
    while (!str_contains($output, "warm\n") && proc_get_status($process)['running']) {
        $temp = max($temp, temporary_space($pid, $dir));
        $output .= (string) fread($pipes[1], 8192);
        usleep(1000);
    }
    stream_set_blocking($pipes[1], true);
    $output .= (string) stream_get_contents($pipes[1]);
    if (proc_close($process) !== 0) {
        if ($measure[0] === 'cellstream') {
            throw new RuntimeException('failed: ' . implode(' ', $measure));
        }
        append($out, $measure, null, ['rss_net' => null, 'median' => null, ...no_measure(timed_out($start) ? 'timeout' : 'failed'), 'temp' => null]);
        continue;
    }
    $result = json_decode(substr($output, (int) strpos($output, "warm\n") + 5), true, flags: JSON_THROW_ON_ERROR);
    assert(is_array($result) && is_array($result['repetitions']) && (is_string($result['version']) || $result['version'] === null));
    $repetitions = $result['repetitions'];
    sort($repetitions);
    append($out, $measure, $result['version'], ['rss_net' => null, 'median' => $repetitions[2], 'repetitions' => $result['repetitions'], 'temp' => $temp]);
}
