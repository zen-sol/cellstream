<?php

declare(strict_types=1);

namespace CellStream\Bench;

use DateTimeImmutable;

/**
 * A dataset of the catalog of §11: every Sheet the same rows of Rows from
 * seed 1, then the empty rows with the row Style 7.
 */
final class Dataset
{
    public function __construct(
        public readonly string $name,
        public readonly int $rows,
        public readonly int $columns = 20,
        public readonly int $sheets = 1,
        public readonly bool $pool = false,
        public readonly bool $styled = false,
        public readonly int $emptyRows = 0,
    ) {}

    /** The datasets `edit` and `append` run on. */
    public const EDITED = ['S', 'M', 'L'];

    /** The File Formats of `edit` and `append`. */
    public const EDITABLE = ['xlsx', 'ods', 'xls'];

    /** The rows `append` adds to S: as many as this dataset, or as fit below it in the grid. */
    public function appended(string $format): self
    {
        $grid = $format === 'xls' ? 65_536 : 1_048_576;
        return new self($this->name, min($this->rows, $grid - 1000));
    }

    /** What `append` leaves: S and the rows added. */
    public function afterAppend(string $format): self
    {
        return new self($this->name, 1000 + $this->appended($format)->rows);
    }

    /**
     * The datasets of a File Format: xls truncated to its grid of 65,536
     * rows and 256 columns, csv without Styles and with one Sheet.
     *
     * @return list<self>
     */
    public static function catalog(string $format): array
    {
        $xls = $format === 'xls';
        $grid = $xls ? 65_536 : 1_048_576;
        $sizes = $xls ? ['S' => 1000, 'L' => $grid] : ['S' => 1000, 'M' => 100_000, 'L' => $grid];
        $catalog = [];
        foreach ($sizes as $size => $rows) {
            $catalog[] = new self($size, $rows);
        }
        if (!$xls) {
            $catalog[] = new self('wide-1K', 1000, 16_384);
            $catalog[] = new self('wide-5K', 5000, 16_384);
        }
        foreach ($sizes as $size => $rows) {
            $catalog[] = new self("pool-$size", $rows, pool: true);
        }
        if ($format === 'csv') {
            return $catalog;
        }
        foreach ($sizes as $size => $rows) {
            $catalog[] = new self("styled-$size", $rows, styled: true);
        }
        $catalog[] = new self('empty-styled', 30, emptyRows: $grid - 30);
        $catalog[] = new self('sheets', min(100_000, $grid), sheets: 10);
        if ($xls) {
            $catalog[] = new self('full', $grid, 256);
            $catalog[] = new self('full-3', $grid, 256, 3, pool: true);
        }
        return $catalog;
    }

    /** The dataset $name of the catalog of a File Format. */
    public static function named(string $format, string $name): self
    {
        foreach (self::catalog($format) as $dataset) {
            if ($dataset->name === $name) {
                return $dataset;
            }
        }
        throw new \InvalidArgumentException("no dataset $name for $format");
    }

    /** Throws unless $values, read from $path, are a Value per Cell of the dataset. */
    public function check(string $path, int $values): void
    {
        if ($values !== $this->rows * $this->columns * $this->sheets) {
            throw new \UnexpectedValueException("$path has $values Values");
        }
    }

    /**
     * The rows of one Sheet.
     *
     * @return \Generator<int, array{list<int|float|string|bool|DateTimeImmutable>, list<int>}>
     */
    public function generate(): \Generator
    {
        return Rows::generate(1, $this->rows, $this->columns, $this->pool, $this->styled);
    }
}
