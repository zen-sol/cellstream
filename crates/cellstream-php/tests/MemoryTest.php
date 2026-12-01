<?php

declare(strict_types=1);

namespace CellStream\Tests;

use PHPUnit\Framework\TestCase;

use function CellStream\memory_peak_usage;
use function CellStream\memory_usage;

final class MemoryTest extends TestCase
{
    public function testTheUsageCountsWhatTheExtensionHoldsSinceItLoaded(): void
    {
        // ext-php-rs keeps the module entry allocated from startup.
        self::assertGreaterThan(0, memory_usage());
    }

    public function testThePeakIsNeverBelowTheUsage(): void
    {
        $usage = memory_usage();

        self::assertGreaterThanOrEqual($usage, memory_peak_usage());
    }
}
