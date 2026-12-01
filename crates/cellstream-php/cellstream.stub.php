<?php

// The PHP API of cellstream (spec §7), written by hand: docblocks in English,
// generics for PHPStan, final classes. `cargo xtask stub --check` compares its
// shape with the stub `cargo php stubs` generates from the extension (§14), so
// a class or a function enters here with the code that implements it.

namespace CellStream;

/**
 * The bytes of native memory cellstream holds now, in the whole process: what
 * the extension allocates outside the memory of PHP, so `memory_limit` and
 * `memory_get_usage()` do not see it.
 */
function memory_usage(): int {}

/**
 * The most bytes of native memory cellstream has held since the process
 * loaded the extension.
 */
function memory_peak_usage(): int {}
