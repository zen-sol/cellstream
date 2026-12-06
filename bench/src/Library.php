<?php

declare(strict_types=1);

namespace CellStream\Bench;

/** A library measured by the runners of §11, through its documented API. */
interface Library
{
    public function name(): string;

    public function version(): string;

    /** @return list<string> the File Formats it is measured on: csv, xls, xlsx, ods */
    public function formats(): array;

    /** Writes every Sheet of the dataset to $path. */
    public function write(Dataset $dataset, string $format, string $path): void;

    /** Reads every Sheet of $path, touching each Value; returns how many are not empty. */
    public function read(string $format, string $path): int;
}
