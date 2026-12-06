<?php

declare(strict_types=1);

namespace CellStream\Bench;

use DateTimeImmutable;

/**
 * fgetcsv and fputcsv, doing the work of the csv of cellstream: the escape
 * off as in RFC 4180, CRLF, a bool as TRUE or FALSE, a date as a DateTime.
 */
final class FgetcsvLibrary implements Library
{
    public function name(): string
    {
        return 'fgetcsv';
    }

    public function version(): string
    {
        return PHP_VERSION;
    }

    public function formats(): array
    {
        return ['csv'];
    }

    public function write(Dataset $dataset, string $format, string $path): void
    {
        $file = fopen($path, 'w') ?: throw new \RuntimeException("cannot write $path");
        foreach ($dataset->generate() as [$values]) {
            $fields = array_map(fn($value) => match (true) {
                is_bool($value) => $value ? 'TRUE' : 'FALSE',
                $value instanceof DateTimeImmutable => $value->format('Y-m-d H:i:s'),
                default => $value,
            }, $values);
            fputcsv($file, $fields, escape: '', eol: "\r\n");
        }
        fclose($file);
    }

    public function read(string $format, string $path): int
    {
        $count = 0;
        $file = fopen($path, 'r') ?: throw new \RuntimeException("cannot read $path");
        while (($values = fgetcsv($file, escape: '')) !== false) {
            foreach ($values as $value) {
                if ($value !== null && $value !== '') {
                    $count++;
                }
            }
        }
        fclose($file);
        return $count;
    }
}
