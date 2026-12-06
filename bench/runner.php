<?php

// What the memory and time runners of §11 share: the options, the measures of
// the catalog, the files the reads start from, the JSONL lines.

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use CellStream\Bench\Dataset;
use CellStream\Bench\Libraries;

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
    return [PHP_BINARY, '-d', "extension=$extension", '-d', 'memory_limit=-1', __DIR__ . '/measure.php', ...$arguments];
}

/**
 * Every measure whose "library format dataset operation" matches $only, as
 * the arguments of measure.php. A read starts from the file cellstream
 * writes once in data/; a write goes to data/ too, out of the temporary
 * directory whose space the time runner measures, and is deleted after.
 *
 * @return Generator<int, list<string>>
 */
function measures(string $extension, string $only): Generator
{
    foreach (Libraries::all() as $name => $library) {
        foreach ($library->formats() as $format) {
            foreach (Dataset::catalog($format) as $dataset) {
                foreach (['write', 'read'] as $operation) {
                    if (preg_match('{' . $only . '}', "$name $format $dataset->name $operation") !== 1) {
                        continue;
                    }
                    @mkdir(__DIR__ . '/data');
                    $path = __DIR__ . "/data/written-" . getmypid() . ".$format";
                    if ($operation === 'read') {
                        $path = __DIR__ . "/data/$dataset->name.$format";
                        if (!file_exists($path)) {
                            $write = measure_command($extension, ['cellstream', $format, $dataset->name, 'write', "$path.part"]);
                            if (proc_close(proc_open($write, [1 => ['file', '/dev/null', 'w']], $pipes) ?: throw new RuntimeException("cannot write $path")) !== 0) {
                                throw new RuntimeException("cannot write $path");
                            }
                            rename("$path.part", $path);
                        }
                    }
                    fwrite(STDERR, "$name $format $dataset->name $operation\n");
                    yield [$name, $format, $dataset->name, $operation, $path];
                    if ($operation === 'write') {
                        unlink($path);
                    }
                }
            }
        }
    }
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
    $line = ['library' => $library, 'version' => $version, 'format' => $format, 'dataset' => $dataset, 'operation' => $operation, ...$fields, 'machine' => php_uname()];
    file_put_contents($out, json_encode($line, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES) . "\n", FILE_APPEND);
}
