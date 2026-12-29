<?php

// The runner of the private memory of §11: what each of 20 PHP processes
// running at once adds to the machine. The processes are forked by this one,
// with the extension and opcache loaded; the peak of Private_Clean +
// Private_Dirty of /proc/PID/smaps_rollup, averaged, net of 20 processes that
// load the harness only. A JSONL line per measure appended to OUT as soon as
// it is taken. Run by `scripts/bench private`, on Linux.
//
//   private.php --extension=PATH --out=OUT [--only=REGEX]
//
// The measures are those of M, and of L in xls, but not of PhpSpreadsheet,
// whose 20 processes do not fit in RAM; --only keeps those whose "library
// format dataset operation" matches REGEX. For the tests BENCH_PROCESSES
// replaces 20 and BENCH_DATASET the dataset.

declare(strict_types=1);

require __DIR__ . '/runner.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

/** Between two forks: started together, two OpenSpout take the same temporary folder. */
const STAGGER_NS = 5_000_000;

[$extension, $out, $only] = options('private.php');

// The parent of the forks is this script again, with its own ini settings.
if (getenv('BENCH_FORKER') === false) {
    putenv('BENCH_FORKER=1');
    pcntl_exec(PHP_BINARY, ['-d', "extension=$extension", '-d', 'opcache.enable_cli=1', '-d', 'memory_limit=-1', '-d', 'display_errors=1', __FILE__, ...array_slice($argv, 1)]);
    throw new RuntimeException('cannot run ' . PHP_BINARY);
}
if (opcache_get_status(false) === false) {
    throw new RuntimeException('opcache is not loaded');
}

/** The private memory of process $pid in bytes, 0 once it is gone. */
function private_memory(int $pid): int
{
    preg_match_all('{^Private_(?:Clean|Dirty):\s+(\d+) kB}m', (string) @file_get_contents("/proc/$pid/smaps_rollup"), $matches);
    return (int) array_sum($matches[1]) * 1024;
}

/**
 * Runs $work in $processes forked children at once, and returns the mean of
 * their peaks of private memory, or why one of them died. A child that has
 * done stops itself, and they all go on to the check $work returns only when
 * every one has: until then none leaves its pages to the others.
 *
 * @param Closure(): (Closure(): void) $work
 */
function fork_round(int $processes, Closure $work): int|string
{
    /** @var array<int, int> $peaks pid => bytes */
    $peaks = [];
    /** @var list<int> $done */
    $done = [];
    $next = 0;
    $why = function (mixed $status): string {
        assert(is_int($status));
        return pcntl_wifsignaled($status) && pcntl_wtermsig($status) === SIGALRM ? 'timeout' : 'failed';
    };
    /** @param array<int> $pids */
    $kill = function (array $pids): void {
        foreach ($pids as $pid) {
            assert(is_int($pid));
            posix_kill($pid, SIGKILL);
            pcntl_waitpid($pid, $status);
        }
    };
    while (count($done) < $processes) {
        if (count($peaks) < $processes && hrtime(true) >= $next) {
            $pid = pcntl_fork();
            if ($pid === -1) {
                throw new RuntimeException('cannot fork');
            }
            if ($pid === 0) {
                $check = $work();
                posix_kill(posix_getpid(), SIGSTOP);
                $check();
                exit(0);
            }
            $peaks[$pid] = 0;
            $next = hrtime(true) + STAGGER_NS;
        }
        foreach (array_diff(array_keys($peaks), $done) as $pid) {
            // The state first: a child found stopped is sampled at its end.
            $changed = pcntl_waitpid($pid, $status, WNOHANG | WUNTRACED);
            $peaks[$pid] = max($peaks[$pid], private_memory($pid));
            if ($changed === 0) {
                continue;
            }
            assert(is_int($status));
            if (!pcntl_wifstopped($status)) {
                $kill(array_diff(array_keys($peaks), [$pid]));
                return $why($status);
            }
            $done[] = $pid;
        }
        usleep(1000);
    }
    array_map(fn(int $pid) => posix_kill($pid, SIGCONT), $done);
    foreach ($done as $i => $pid) {
        pcntl_waitpid($pid, $status);
        assert(is_int($status));
        if (!pcntl_wifexited($status) || pcntl_wexitstatus($status) !== 0) {
            $kill(array_slice($done, $i + 1));
            return $why($status);
        }
    }
    return intdiv(array_sum($peaks), $processes);
}

/**
 * The work of a child on a measure, then the check of its Values: a write is
 * read back by the library, and its file deleted.
 *
 * @param list<string> $measure the arguments of measure.php
 * @return Closure(): (Closure(): void)
 */
function work(array $measure): Closure
{
    [$name, $format, $datasetName, $operation, $path] = $measure;
    return function () use ($name, $format, $datasetName, $operation, $path): Closure {
        if ($name !== 'cellstream') {
            pcntl_alarm(time_limit());
        }
        $library = Libraries::all()[$name];
        $dataset = Dataset::named($format, $datasetName);
        if ($operation === 'read') {
            $values = $library->read($format, $path);
            return fn() => $dataset->check($path, $values);
        }
        $own = dirname($path) . '/written-' . posix_getpid() . ".$format";
        $library->write($dataset, $format, $own);
        return function () use ($library, $dataset, $format, $own): void {
            $dataset->check($own, $library->read($format, $own));
            unlink($own);
        };
    };
}

$processes = (int) (getenv('BENCH_PROCESSES') ?: 20);
$dataset = getenv('BENCH_DATASET');
$chosen = '^(?!phpspreadsheet )' . ($dataset === false ? '\S+ (\S+ M|xls L) ' : "\S+ \S+ $dataset ") . '(write|read)$';
$baseline = fork_round($processes, fn() => fn() => null);
assert(is_int($baseline));
foreach (measures($extension, $only, $chosen) as $measure) {
    [$name, $format, , $operation] = $measure;
    $result = 0;
    // A first round on S fills opcache.
    foreach (measures($extension, "^$name $format S $operation\$") as $warmUp) {
        $result = fork_round($processes, work($warmUp));
    }
    if (is_int($result)) {
        $result = fork_round($processes, work($measure));
    }
    if (is_int($result)) {
        append($out, $measure, Libraries::all()[$name]->version(), ['private_net' => $result - $baseline, 'processes' => $processes]);
        continue;
    }
    // The files of the children that did not reach the end.
    array_map(unlink(...), glob(__DIR__ . '/data/written-*') ?: []);
    if ($name === 'cellstream') {
        throw new RuntimeException('failed: ' . implode(' ', $measure));
    }
    append($out, $measure, null, ['private_net' => null, ...no_measure($result), 'processes' => $processes]);
}
