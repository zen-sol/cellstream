<?php

// The hooks of the cargo feature test-hooks (src/internal.rs), for PHPStan
// only: never in a released binary, hence absent from cellstream.stub.php.

declare(strict_types=1);

namespace CellStream\Internal;

/** Panics, for the test that a panic reaches PHP as `\Error`. */
function panic(): void {}

/**
 * The budget Reader::open would take from cellstream.memory_budget.
 *
 * @throws \ValueError
 */
function memory_budget(): int {}

/** The directory Reader::open would take from cellstream.temp_dir. */
function temp_dir(): string {}

/**
 * The check Reader::open would make of the csv options.
 *
 * @throws \ValueError
 */
function csv_read_options(\CellStream\CsvOptions $options): void {}

/**
 * The check Writer::create would make of the csv options.
 *
 * @throws \ValueError
 */
function csv_write_options(\CellStream\CsvOptions $options): void {}

/**
 * The filesystem path Reader::open would open for $path, or null for a URL.
 *
 * @throws \ValueError
 */
function path(string $path): ?string {}

/** Panics inside a method of $writer, for the test that a panic poisons it. */
function panic_in(\CellStream\Writer $writer): void {}

/** Panics inside a method of $editor, for the test that a panic poisons it. */
function panic_in_editor(\CellStream\Editor $editor): void {}

/** The Writer goes on as if addRow had written the row numbered $row. */
function row_written(\CellStream\Writer $writer, int $row): void {}

/** A URL opened through the streams of PHP, as Reader::open opens it. */
final class Stream
{
    /** @throws \Exception */
    public function __construct(string $url, string $mode) {}

    /** @throws \Exception */
    public function read(int $length): string {}

    /** @throws \Exception */
    public function write(string $data): void {}

    /** Whether the stream can seek, or goes through spool. */
    public function seekable(): bool {}

    /**
     * The new position.
     *
     * @throws \Exception
     */
    public function seek(int $offset, int $whence): int {}
}
