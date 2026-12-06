<?php

declare(strict_types=1);

namespace CellStream\Bench;

/** The libraries the runners measure, by name. */
final class Libraries
{
    /** @return array<string, Library> */
    public static function all(): array
    {
        $libraries = [new CellStreamLibrary(), new OpenSpoutLibrary(), new FgetcsvLibrary(), new PhpSpreadsheetLibrary()];
        return array_combine(array_map(fn(Library $l) => $l->name(), $libraries), $libraries);
    }
}
