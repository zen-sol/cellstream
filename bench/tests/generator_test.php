<?php

// The generator of the datasets of §11 gives the same numbers and rows on
// every machine and version: the expected values come from a separate
// implementation with unbounded integers, and the Rust port must give the
// same hashes (crates/cellstream/tests/bench_generator.rs). Run by scripts/bench; exits 1 on a failure.

declare(strict_types=1);

require __DIR__ . '/../vendor/autoload.php';
require __DIR__ . '/helpers.php';

use CellStream\Bench\Rng;
use CellStream\Bench\Rows;

use function CellStream\Bench\Tests\check;
use function CellStream\Bench\Tests\digest;

$passed = [];

$rng = new Rng(1);
$numbers = [];
for ($i = 0; $i < 4; $i++) {
    $numbers[] = sprintf('%016x', $rng->next());
}
$passed[] = check('xorshift128+ from seed 1', ['9e3779b97f4a7c15', '38fe3c2e337aabe9', '775efab7082a3fc2', '577844067d4737d8'], $numbers);

$passed[] = check('dataset S', '557ab871cfb7e19e8a3ffb9f9c61d577761ba4f9dd11ef364f50a65706766f22', digest(Rows::generate(1, 1000)));
$passed[] = check('dataset S, repeated strings', 'b803536f430eec1dce5ac3b9b2bad0c37a97e21e655220383cd75ec4936ba00e', digest(Rows::generate(1, 1000, pool: true)));
$passed[] = check('dataset S, Cells with Style', 'b87e255489cf850818462ab884847471f525ee455ed8b49415980ae2bea2cfab', digest(Rows::generate(1, 1000, styled: true)));

exit(in_array(false, $passed, true) ? 1 : 0);
