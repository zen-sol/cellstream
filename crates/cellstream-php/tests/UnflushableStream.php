<?php

declare(strict_types=1);

namespace CellStream\Tests;

/** A stream wrapper of PHP that takes every write and fails to flush. */
final class UnflushableStream
{
    /** @var resource|null set by PHP */
    public $context;

    public function stream_open(string $path, string $mode, int $options, ?string &$openedPath): bool
    {
        return true;
    }

    public function stream_write(string $data): int
    {
        return \strlen($data);
    }

    public function stream_flush(): bool
    {
        return false;
    }
}
