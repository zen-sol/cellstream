<?php

declare(strict_types=1);

namespace CellStream\Bench;

use Composer\InstalledVersions;
use DateTimeImmutable;
use PhpOffice\PhpSpreadsheet\Cell\DataType;
use PhpOffice\PhpSpreadsheet\IOFactory;
use PhpOffice\PhpSpreadsheet\Shared\Date;
use PhpOffice\PhpSpreadsheet\Spreadsheet;
use PhpOffice\PhpSpreadsheet\Style\Fill;
use PhpOffice\PhpSpreadsheet\Style\Style;
use PhpOffice\PhpSpreadsheet\Worksheet\Worksheet;

/**
 * PhpSpreadsheet, from its documentation only: a Style applied to
 * each Cell with applyFromArray, as the recipes advise; the Style of an
 * empty row by its index with addCellXf and setXfIndex, from the API
 * reference. The reads load data only, without empty Cells.
 */
final class PhpSpreadsheetLibrary implements EditingLibrary
{
    public function name(): string
    {
        return 'phpspreadsheet';
    }

    public function version(): string
    {
        return (string) InstalledVersions::getPrettyVersion('phpoffice/phpspreadsheet');
    }

    public function formats(): array
    {
        return ['csv', 'xls', 'xlsx', 'ods'];
    }

    public function write(Dataset $dataset, string $format, string $path): void
    {
        $styles = self::styles(false);
        $dates = self::styles(true);
        if ($format === 'csv') {
            // The csv holds the text a date shows: that of cellstream.
            $dates[0] = ['numberFormat' => ['formatCode' => 'yyyy-mm-dd hh:mm:ss']];
        }
        $spreadsheet = new Spreadsheet();
        $rowStyle = new Style();
        $rowStyle->applyFromArray($styles[7] ?? []);
        $spreadsheet->addCellXf($rowStyle);
        $rowXf = count($spreadsheet->getCellXfCollection()) - 1;
        for ($sheet = 1; $sheet <= $dataset->sheets; $sheet++) {
            $worksheet = $sheet === 1 ? $spreadsheet->getActiveSheet() : $spreadsheet->createSheet();
            $worksheet->setTitle("Sheet$sheet");
            $row = self::fill($worksheet, $dataset, 0, $styles, $dates);
            for ($empty = 0; $empty < $dataset->emptyRows; $empty++) {
                $worksheet->getRowDimension(++$row)->setXfIndex($rowXf);
            }
        }
        IOFactory::createWriter($spreadsheet, ucfirst($format))->save($path);
        $spreadsheet->disconnectWorksheets();
    }

    public function read(string $format, string $path): int
    {
        $count = 0;
        $reader = IOFactory::createReader(ucfirst($format));
        $reader->setReadDataOnly(true);
        $reader->setReadEmptyCells(false);
        $spreadsheet = $reader->load($path);
        foreach ($spreadsheet->getWorksheetIterator() as $worksheet) {
            foreach ($worksheet->getRowIterator() as $row) {
                $cells = $row->getCellIterator();
                $cells->setIterateOnlyExistingCells(true);
                foreach ($cells as $cell) {
                    $value = $cell->getValue();
                    if ($value !== null && $value !== '') {
                        $count++;
                    }
                }
            }
        }
        $spreadsheet->disconnectWorksheets();
        return $count;
    }

    public function edit(string $source, string $path): void
    {
        $spreadsheet = IOFactory::load($source);
        $spreadsheet->getActiveSheet()->setCellValueExplicit('C1', 'changed', DataType::TYPE_STRING);
        IOFactory::createWriter($spreadsheet, ucfirst(pathinfo($path, PATHINFO_EXTENSION)))->save($path);
        $spreadsheet->disconnectWorksheets();
    }

    public function append(Dataset $rows, string $source, string $path): void
    {
        $spreadsheet = IOFactory::load($source);
        $worksheet = $spreadsheet->getActiveSheet();
        self::fill($worksheet, $rows, $worksheet->getHighestRow(), self::styles(false), self::styles(true));
        IOFactory::createWriter($spreadsheet, ucfirst(pathinfo($path, PATHINFO_EXTENSION)))->save($path);
        $spreadsheet->disconnectWorksheets();
    }

    /**
     * Writes the rows of $dataset below row $row; returns the last one.
     *
     * @param list<?array<string, mixed>> $styles
     * @param list<?array<string, mixed>> $dates
     */
    private static function fill(Worksheet $worksheet, Dataset $dataset, int $row, array $styles, array $dates): int
    {
        foreach ($dataset->generate() as [$values, $indexes]) {
            $row++;
            foreach ($values as $i => $value) {
                $cell = $worksheet->getCell([$i + 1, $row]);
                if (is_string($value)) {
                    $cell->setValueExplicit($value, DataType::TYPE_STRING);
                } elseif ($value instanceof DateTimeImmutable) {
                    $cell->setValue(Date::PHPToExcel($value));
                } else {
                    $cell->setValue($value);
                }
                $style = ($value instanceof DateTimeImmutable ? $dates : $styles)[$indexes[$i] ?? 0];
                if ($style !== null) {
                    $cell->getStyle()->applyFromArray($style);
                }
            }
        }
        return $row;
    }

    /**
     * The style arrays of the indexes, whose bits are bold, the fill FFFF00
     * and the number format 0.00; 0 is none. For a date, without 0.00 the
     * format of a DateTime that cellstream writes (§5.1, ID 22), or it reads
     * as a number.
     *
     * @return list<?array<string, mixed>>
     */
    private static function styles(bool $date): array
    {
        $styles = [];
        for ($index = 0; $index < 8; $index++) {
            $style = [];
            if ($index & 1) {
                $style['font'] = ['bold' => true];
            }
            if ($index & 2) {
                $style['fill'] = ['fillType' => Fill::FILL_SOLID, 'startColor' => ['argb' => 'FFFFFF00']];
            }
            if ($index & 4) {
                $style['numberFormat'] = ['formatCode' => '0.00'];
            } elseif ($date) {
                $style['numberFormat'] = ['formatCode' => 'm/d/yy h:mm'];
            }
            $styles[] = $style === [] ? null : $style;
        }
        return $styles;
    }
}
