<?php

declare(strict_types=1);

namespace CellStream\Bench;

/** A library that also edits an existing xlsx, ods or xls, measured by the runners of §11. */
interface EditingLibrary extends Library
{
    /** Changes the String in C1 of the file at $source and saves it to $path. */
    public function edit(string $source, string $path): void;

    /** Adds the rows of $rows at the end of the file at $source and saves it to $path. */
    public function append(Dataset $rows, string $source, string $path): void;
}
