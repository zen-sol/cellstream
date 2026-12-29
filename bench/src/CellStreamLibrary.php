<?php

declare(strict_types=1);

namespace CellStream\Bench;

use CellStream\Cell;
use CellStream\Editor;
use CellStream\Font;
use CellStream\Format;
use CellStream\Reader;
use CellStream\Style;
use CellStream\Writer;

/** cellstream, with the default Memory Budget. */
final class CellStreamLibrary implements EditingLibrary
{
    public function name(): string
    {
        return 'cellstream';
    }

    public function version(): string
    {
        return (string) phpversion('cellstream');
    }

    public function formats(): array
    {
        return ['csv', 'xls', 'xlsx', 'ods'];
    }

    public function write(Dataset $dataset, string $format, string $path): void
    {
        $styles = self::styles();
        $writer = Writer::create($path, Format::from($format));
        for ($sheet = 1; $sheet <= $dataset->sheets; $sheet++) {
            $rows = $writer->addSheet("Sheet$sheet");
            foreach ($dataset->generate() as [$values, $indexes]) {
                foreach ($indexes as $i => $index) {
                    $values[$i] = new Cell($values[$i], style: $styles[$index]);
                }
                $rows->addRow($values);
            }
            for ($row = 0; $row < $dataset->emptyRows; $row++) {
                $rows->addRow([], $styles[7]);
            }
        }
        $writer->close();
    }

    public function read(string $format, string $path): int
    {
        $count = 0;
        $reader = Reader::open($path, Format::from($format));
        foreach ($reader->sheets() as $sheet) {
            foreach ($sheet->rows() as $values) {
                foreach ($values as $value) {
                    if ($value !== null) {
                        $count++;
                    }
                }
            }
        }
        $reader->close();
        return $count;
    }

    public function edit(string $source, string $path): void
    {
        $editor = Editor::open($source);
        $editor->setCell('C1', 'changed');
        $editor->save($path);
    }

    public function append(Dataset $rows, string $source, string $path): void
    {
        $editor = Editor::open($source);
        foreach ($rows->generate() as [$values]) {
            $editor->appendRow($values);
        }
        $editor->save($path);
    }

    /**
     * The 8 Styles of the indexes, whose bits are bold, the fill FFFF00 and
     * the number format 0.00; 0 is none.
     *
     * @return list<?Style>
     */
    private static function styles(): array
    {
        $styles = [null];
        for ($index = 1; $index < 8; $index++) {
            $styles[] = new Style(
                font: $index & 1 ? new Font(bold: true) : null,
                fill: $index & 2 ? 'FFFF00' : null,
                numberFormat: $index & 4 ? '0.00' : null,
            );
        }
        return $styles;
    }
}
