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

require __DIR__ . '/vendor/autoload.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

$options = getopt('', ['extension:', 'out:', 'only:']);
$extension = $options['extension'] ?? null;
$out = $options['out'] ?? null;
$only = $options['only'] ?? '';
if (!is_string($extension) || !is_string($out) || !is_string($only)) {
    fwrite(STDERR, "usage: memory.php --extension=PATH --out=OUT [--only=REGEX]\n");
    exit(2);
}

/**
 * Runs measure.php in a new process.
 *
 * @param list<string> $arguments
 * @return array{rss: int, version: ?string}
 */
function measure(string $extension, array $arguments): array
{
    $command = [PHP_BINARY, '-d', "extension=$extension", '-d', 'memory_limit=-1', __DIR__ . '/measure.php', ...$arguments];
    $process = proc_open($command, [1 => ['pipe', 'w']], $pipes);
    if ($process === false) {
        throw new RuntimeException('cannot start ' . implode(' ', $command));
    }
    $output = (string) stream_get_contents($pipes[1]);
    if (proc_close($process) !== 0) {
        throw new RuntimeException('failed: ' . implode(' ', $arguments));
    }
    $result = json_decode($output, true, flags: JSON_THROW_ON_ERROR);
    assert(is_array($result) && is_int($result['rss']) && (is_string($result['version']) || $result['version'] === null));
    return ['rss' => $result['rss'], 'version' => $result['version']];
}

$baseline = measure($extension, ['baseline'])['rss'];
$machine = php_uname();
$temp = sys_get_temp_dir() . '/cellstream-bench-' . getmypid();
foreach (Libraries::all() as $name => $library) {
    foreach ($library->formats() as $format) {
        foreach (Dataset::catalog($format) as $dataset) {
            foreach (['write', 'read'] as $operation) {
                if (preg_match('{' . $only . '}', "$name $format $dataset->name $operation") !== 1) {
                    continue;
                }
                $path = $temp;
                if ($operation === 'read') {
                    $path = __DIR__ . "/data/$dataset->name.$format";
                    if (!file_exists($path)) {
                        @mkdir(dirname($path));
                        measure($extension, ['cellstream', $format, $dataset->name, 'write', "$path.part"]);
                        rename("$path.part", $path);
                    }
                }
                fwrite(STDERR, "$name $format $dataset->name $operation\n");
                $result = measure($extension, [$name, $format, $dataset->name, $operation, $path]);
                if ($operation === 'write') {
                    unlink($path);
                }
                $line = [
                    'library' => $name,
                    'version' => $result['version'],
                    'format' => $format,
                    'dataset' => $dataset->name,
                    'operation' => $operation,
                    'rss_net' => $result['rss'] - $baseline,
                    // shortcut: the temporary space is not measured yet, 8.8 records it with the time.
                    'temp' => null,
                    'machine' => $machine,
                ];
                file_put_contents($out, json_encode($line, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES) . "\n", FILE_APPEND);
            }
        }
    }
}
