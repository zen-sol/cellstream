<?php

declare(strict_types=1);

namespace CellStream\Bench;

use Composer\InstalledVersions;
use DateTimeImmutable;
use OpenSpout\Common\Entity\Row;
use OpenSpout\Common\Entity\Style\Color;
use OpenSpout\Common\Entity\Style\Style;
use OpenSpout\Reader\CSV\Reader as CsvReader;
use OpenSpout\Reader\ODS\Reader as OdsReader;
use OpenSpout\Reader\XLSX\Reader as XlsxReader;
use OpenSpout\Writer\CSV\Writer as CsvWriter;
use OpenSpout\Writer\ODS\Writer as OdsWriter;
use OpenSpout\Writer\XLSX\Options as XlsxOptions;
use OpenSpout\Writer\XLSX\Writer as XlsxWriter;

/**
 * OpenSpout, from its documentation only, in its fastest documented
 * configuration: inline strings in xlsx (the default, "faster to process").
 */
final class OpenSpoutLibrary implements Library
{
    public function name(): string
    {
        return 'openspout';
    }

    public function version(): string
    {
        return (string) InstalledVersions::getPrettyVersion('openspout/openspout');
    }

    public function formats(): array
    {
        return ['csv', 'xlsx', 'ods'];
    }

    public function write(Dataset $dataset, string $format, string $path): void
    {
        $styles = self::styles(false);
        $dates = self::styles(true);
        if ($format === 'xlsx') {
            $options = new XlsxOptions();
            $options->SHOULD_USE_INLINE_STRINGS = true;
            $writer = new XlsxWriter($options);
        } else {
            $writer = $format === 'csv' ? new CsvWriter() : new OdsWriter();
        }
        $writer->openToFile($path);
        for ($sheet = 1; $sheet <= $dataset->sheets; $sheet++) {
            if (!$writer instanceof CsvWriter) {
                ($sheet === 1 ? $writer->getCurrentSheet() : $writer->addNewSheetAndMakeItCurrent())->setName("Sheet$sheet");
            }
            foreach ($dataset->generate() as [$values, $indexes]) {
                if ($format === 'csv') {
                    $writer->addRow(Row::fromValues(FgetcsvLibrary::fields($values)));
                    continue;
                }
                $columnStyles = [];
                foreach ($values as $i => $value) {
                    $style = ($value instanceof DateTimeImmutable ? $dates : $styles)[$indexes[$i] ?? 0];
                    if ($style !== null) {
                        $columnStyles[$i] = $style;
                    }
                }
                $writer->addRow(Row::fromValuesWithStyles($values, columnStyles: $columnStyles));
            }
            for ($row = 0; $row < $dataset->emptyRows; $row++) {
                $writer->addRow(new Row([], $styles[7]));
            }
        }
        $writer->close();
    }

    public function read(string $format, string $path): int
    {
        $count = 0;
        $reader = match ($format) {
            'csv' => new CsvReader(),
            'xlsx' => new XlsxReader(),
            default => new OdsReader(),
        };
        $reader->open($path);
        foreach ($reader->getSheetIterator() as $sheet) {
            foreach ($sheet->getRowIterator() as $row) {
                foreach ($row->getCells() as $cell) {
                    $value = $cell->getValue();
                    if ($value !== null && $value !== '') {
                        $count++;
                    }
                }
            }
        }
        $reader->close();
        return $count;
    }

    /**
     * The Styles of the indexes, whose bits are bold, the fill FFFF00 and the
     * number format 0.00; 0 is none. For a date, without 0.00 the format of
     * a DateTime that cellstream writes (§5.1, ID 22), or it reads as a
     * number.
     *
     * @return list<?Style>
     */
    private static function styles(bool $date): array
    {
        $styles = [];
        for ($index = 0; $index < 8; $index++) {
            if ($index === 0 && !$date) {
                $styles[] = null;
                continue;
            }
            $style = new Style();
            if ($index & 1) {
                $style->setFontBold();
            }
            if ($index & 2) {
                $style->setBackgroundColor(Color::rgb(255, 255, 0));
            }
            if ($index & 4) {
                $style->setFormat('0.00');
            } elseif ($date) {
                $style->setFormat('m/d/yy h:mm');
            }
            $styles[] = $style;
        }
        return $styles;
    }
}
