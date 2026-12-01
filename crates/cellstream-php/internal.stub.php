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
