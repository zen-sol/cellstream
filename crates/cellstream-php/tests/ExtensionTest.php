<?php

declare(strict_types=1);

namespace CellStream\Tests;

use PHPUnit\Framework\TestCase;

final class ExtensionTest extends TestCase
{
    public function testTheExtensionIsLoaded(): void
    {
        self::assertTrue(\extension_loaded('cellstream'));
    }
}
