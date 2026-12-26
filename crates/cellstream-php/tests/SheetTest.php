<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Border;
use CellStream\BorderStyle;
use CellStream\Cell;
use CellStream\CorruptWorkbook;
use CellStream\CsvOptions;
use CellStream\DateOrder;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\Format;
use CellStream\HAlign;
use CellStream\InvalidUsage;
use CellStream\Reader;
use CellStream\Underline;
use CellStream\VAlign;
use PHPUnit\Framework\TestCase;

final class SheetTest extends TestCase
{
    use Workbooks;

    public function testRowsAreKeyedByTheirNumberAsDenseListsWithoutTrailingEmpties(): void
    {
        // Spec §7.2: the key is the row of the file from 1, column A at 0.
        $rows = self::csv("a,,b,,\n\n,c\n")->rows();

        self::assertSame([1 => ['a', null, 'b'], 3 => [null, 'c']], iterator_to_array($rows));
    }

    public function testWithoutSkippingAMissingRowBetweenTwoIsEmpty(): void
    {
        $rows = self::csv("a\n\n\nb\n\n")->rows(skipEmptyRows: false);

        self::assertSame([1 => ['a'], 2 => [], 3 => [], 4 => ['b']], iterator_to_array($rows));
    }

    public function testRowsRewindLikeAGenerator(): void
    {
        // Spec §7 (Q2).
        $rows = self::csv("a\nb\n")->rows();
        $rows->rewind();
        $rows->rewind();
        self::assertSame([1, ['a']], [$rows->key(), $rows->current()]);
        $rows->next();
        self::assertSame([2, ['b']], [$rows->key(), $rows->current()]);

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the iteration cannot go back');
        $rows->rewind();
    }

    public function testASheetGivesItsRowsOnce(): void
    {
        // Spec §7.2: as rows() or as cells().
        $sheet = self::csv("a\n");
        iterator_to_array($sheet->rows());

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the rows of a Sheet can be read only once');
        $sheet->cells();
    }

    public function testChoosingAnotherSheetEndsTheRowsOfThePreviousOne(): void
    {
        // Spec §7.2: one Sheet at a time, also one never iterated.
        $path = self::ods(['content.xml' => self::content(['A' => ['a1', 'a2'], 'B' => ['b1']])]);
        $reader = Reader::open($path);
        $a = $reader->sheet('A');
        $rows = $a->rows();
        self::assertSame(['a1'], $rows->current());
        $b = $reader->sheet('B');
        self::assertSame([1 => ['b1']], iterator_to_array($b->rows()));

        try {
            $rows->next();
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertSame('another Sheet was chosen after this one', $e->getMessage());
        }
        $stale = $reader->sheet('A');
        $reader->sheet('B');
        try {
            iterator_to_array($stale->rows());
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertSame('another Sheet was chosen after this one', $e->getMessage());
        }
        unlink($path);
    }

    public function testTheRowsEndWhenTheReaderIsClosed(): void
    {
        $reader = Reader::open('data://text/plain,a%0Ab', format: Format::Csv);
        $rows = $reader->firstSheet()->rows();
        $rows->current();
        $reader->close();

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the Reader is closed');
        $rows->next();
    }

    public function testAnErrorOfTheCoreComesFromTheStepThatMeetsIt(): void
    {
        // Spec §8.5: an invalid byte on the second line of a UTF-8 csv.
        $rows = self::csv("a\n\xFF\n")->rows();
        self::assertSame(['a'], $rows->current());

        $this->expectException(CorruptWorkbook::class);
        $rows->next();
    }

    public function testAWholeNumberWithin2To53IsAnInt(): void
    {
        // Spec §7.1, §9.4: the forms of the Type Inference of csv.
        $rows = self::csv("3,3.5,9007199254740992,-9007199254740992,9.007199254740994E+15,1E+21\n", inferTypes: true)->rows();

        self::assertSame([1 => [3, 3.5, 9007199254740992, -9007199254740992, 9007199254740994.0, 1.0E+21]], iterator_to_array($rows));
    }

    public function testTheLocalFormsOfACsvAreReadAsDeclared(): void
    {
        // Spec §9.4 (#323): U+202F is more than one byte.
        foreach (['.' => '1.234,5', "\u{202F}" => "1\u{202F}234,5"] as $separator => $number) {
            $row = self::csvWith("01/03/2024 13:45;$number\n", new CsvOptions(
                delimiter: ';',
                inferTypes: true,
                decimalSeparator: ',',
                dateOrder: DateOrder::DayMonthYear,
                dateSeparator: '/',
                thousandsSeparator: $separator,
            ))->rows()->current();

            self::assertInstanceOf(\DateTimeImmutable::class, $row[0]);
            self::assertSame('2024-03-01 13:45:00', $row[0]->format('Y-m-d H:i:s'));
            self::assertSame(1234.5, $row[1]);
        }
    }

    public function testAnErrorIsAnErrorValueWithItsCode(): void
    {
        // Spec §7.1, §9.4: a code in any case is the known one.
        $row = self::csv("#DIV/0!,#n/a,TRUE\n", inferTypes: true)->rows()->current();

        self::assertInstanceOf(ErrorValue::class, $row[0]);
        self::assertSame('#DIV/0!', $row[0]->code);
        self::assertInstanceOf(ErrorValue::class, $row[1]);
        self::assertSame('#N/A', $row[1]->code);
        self::assertTrue($row[2]);
    }

    public function testDatesAreDateTimeImmutableInTheDefaultTimeZoneWithTheirWallTime(): void
    {
        // Spec §7.1: a Date at midnight; the microseconds stay.
        $zone = date_default_timezone_get();
        date_default_timezone_set('America/New_York');
        try {
            $row = self::csv("2024-03-01,0001-01-01 13:37:05.25\n", inferTypes: true)->rows()->current();
        } finally {
            date_default_timezone_set($zone);
        }

        $dates = array_map(static fn(mixed $date): array => [
            $date instanceof \DateTimeImmutable ? $date->format('Y-m-d H:i:s.u') : $date,
            $date instanceof \DateTimeImmutable ? $date->getTimezone()->getName() : null,
        ], $row);
        self::assertSame([
            ['2024-03-01 00:00:00.000000', 'America/New_York'],
            ['0001-01-01 13:37:05.250000', 'America/New_York'],
        ], $dates);
    }

    public function testADurationIsADateIntervalInHoursWithoutDays(): void
    {
        // Spec §7.1 (7.11, user decision): like new DateInterval('PT36H30M').
        $row = self::csv("36:30:00,-0:00:01.5\n", inferTypes: true)->rows()->current();

        $parts = array_map(static fn(mixed $interval): array => $interval instanceof \DateInterval
            ? [$interval->d, $interval->h, $interval->i, $interval->s, $interval->f, $interval->invert, $interval->days]
            : [$interval], $row);
        self::assertSame([[0, 36, 30, 0, 0.0, 0, false], [0, 0, 0, 1, 0.5, 1, false]], $parts);
    }

    public function testRawDatesKeepTheSerialAsANumber(): void
    {
        // Spec §7.2: B1 of dates-1900.xlsx is 1900-01-01, serial 1.
        $path = self::fixture('excel/dates-1900.xlsx');

        $date = Reader::open($path)->firstSheet()->rows()->current()[1] ?? null;
        $serial = Reader::open($path, rawDates: true)->firstSheet()->rows()->current()[1] ?? null;

        self::assertSame('1900-01-01', $date instanceof \DateTimeImmutable ? $date->format('Y-m-d') : $date);
        self::assertSame(1, $serial);
    }

    public function testCellsGiveTheValueAndTheFormulaOfEachCellAndNullWithoutOne(): void
    {
        // Spec §7, §9.3: a formula with another prefix has no text.
        $path = self::ods(['content.xml' => self::table(
            '<table:table-row><table:table-cell office:value-type="float" office:value="2" table:formula="of:=1+1"/>'
            . '<table:table-cell/><table:table-cell office:value-type="string" table:formula="xx:=A1" xmlns:xx="urn:x">'
            . '<text:p>x</text:p></table:table-cell></table:table-row>',
        )]);

        $rows = iterator_to_array(Reader::open($path)->firstSheet()->cells());

        self::assertSame([1 => [[2, '=1+1', true, null], null, ['x', null, true, null]]], self::described($rows));
        unlink($path);
    }

    public function testARowOfEmptyCellsWithAStyleIsEmptyOnlyForRows(): void
    {
        // Spec §7.2, §9.0.
        $path = self::ods(['content.xml' => self::table(
            '<table:table-row><table:table-cell table:style-name="ce1"/></table:table-row>'
            . '<table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row>',
            '<style:style style:name="ce1" style:family="table-cell"><style:table-cell-properties fo:background-color="#ff0000"/></style:style>',
        )]);

        $rows = iterator_to_array(Reader::open($path)->firstSheet()->rows());
        $cells = iterator_to_array(Reader::open($path)->firstSheet()->cells());

        self::assertSame([2 => ['x']], $rows);
        self::assertSame([1, 2], array_keys($cells));
        self::assertSame([null, null, false], array_slice(self::described($cells)[1][0] ?? [], 0, 3));
        $style = $cells[1][0]?->style;
        self::assertSame(['#FF0000', null, null], [$style?->fill, $style?->font, $style?->borders]);
        unlink($path);
    }

    public function testACellGivesEachPropertyOfItsStyleAndNullForTheOthers(): void
    {
        // Spec §5.3, §5.3.1, §7, §9.3; `locked` true is the neutral value (Q12), so null.
        $path = self::ods(['content.xml' => self::table(
            '<table:table-row><table:table-cell table:style-name="ce1"/><table:table-cell table:style-name="ce2"/></table:table-row>',
            '<number:number-style style:name="N1" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0">'
            . '<number:number number:decimal-places="2" number:min-integer-digits="1"/></number:number-style>'
            . '<style:style style:name="ce1" style:family="table-cell" style:data-style-name="N1">'
            . '<style:table-cell-properties fo:background-color="#ffff00" fo:border-top="thick solid #00ff00"'
            . ' fo:border-bottom="thin solid #000000" style:vertical-align="top" fo:wrap-option="wrap"'
            . ' style:shrink-to-fit="true" style:rotation-angle="45" style:direction="ttb" style:cell-protect="hidden-and-protected"/>'
            . '<style:paragraph-properties fo:text-align="center"/>'
            . '<style:text-properties fo:font-family="Arial" fo:font-size="14pt" fo:font-weight="bold" fo:font-style="italic"'
            . ' style:text-underline-style="solid" style:text-line-through-style="solid" fo:color="#0000ff"/></style:style>'
            . '<style:style style:name="ce2" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>',
        )]);

        $cells = Reader::open($path)->firstSheet()->cells()->current();

        $font = static fn(?Font $font): ?array => $font === null ? null
            : [$font->name, $font->size, $font->bold, $font->italic, $font->underline, $font->strikethrough, $font->color];
        $border = static fn(?Border $border): ?array => $border === null ? null : [$border->style, $border->color];
        $described = array_map(static fn(?Cell $cell): ?array => ($style = $cell?->style) === null ? null : [
            $font($style->font), $style->fill,
            $style->borders === null ? null : array_map($border, [$style->borders->top, $style->borders->right, $style->borders->bottom, $style->borders->left]),
            $style->hAlign, $style->vAlign, $style->wrapText, $style->shrinkToFit, $style->rotation,
            $style->verticalText, $style->locked, $style->hidden, $style->numberFormat,
        ], $cells);
        self::assertSame([
            [
                ['Arial', 14.0, true, true, Underline::Single, true, '#0000FF'], '#FFFF00',
                [[BorderStyle::Thick, '#00FF00'], null, [BorderStyle::Thin, '#000000'], null],
                HAlign::Center, VAlign::Top, true, true, 45, true, null, true, '0.00',
            ],
            [[null, null, true, null, null, null, null], null, null, null, null, null, null, null, null, null, null, null],
        ], $described);
        unlink($path);
    }

    public function testTheSameStyleIsTheSameObjectInEveryRow(): void
    {
        // Spec §7.2 (Q9): one cache per Reader.
        $path = self::ods(['content.xml' => self::table(
            str_repeat('<table:table-row><table:table-cell table:style-name="ce1"/></table:table-row>', 2),
            '<style:style style:name="ce1" style:family="table-cell"><style:table-cell-properties fo:background-color="#ff0000"/></style:style>',
        )]);

        $rows = iterator_to_array(Reader::open($path)->firstSheet()->cells());

        self::assertNotNull($rows[1][0]?->style);
        self::assertSame($rows[1][0]->style, $rows[2][0]?->style);
        unlink($path);
    }

    public function testColumnWidthsAreInCharactersFromColumnAWithNullForTheDefault(): void
    {
        // The table of excel/README.md: 0, 0.5, 1, 2, default, 10, 15.5
        // (114 px, shown 15.57), 50, 100 and 255 characters in A to J.
        $sheet = Reader::open(self::fixture('excel/column-widths-calibri11.xlsx'))->firstSheet();

        $widths = $sheet->columnWidths();

        self::assertSame([0, 1, 2, 3, 4, 5, 6, 7, 8, 9], array_keys($widths));
        self::assertNull($widths[4]);
        self::assertEqualsWithDelta([0.0, 0.5, 1.0, 2.0, null, 10.0, 15.57, 50.0, 100.0, 255.0], $widths, 0.005);
    }

    public function testTheDefaultColumnWidthIsInCharactersWithNullForTheOneOfExcel(): void
    {
        // Spec §5.4; the pixels of generation-log-default-width.json: 80, 75
        // and 0, read back as (80 - 5) / 7, 10 and 0 characters.
        $reader = Reader::open(self::fixture('excel/default-width-written.xlsx'));
        $width = static fn(string $name): ?float => $reader->sheet($name)->defaultColumnWidth();

        self::assertNull($width('none'));
        self::assertEqualsWithDelta(10.714, $width('base 10'), 0.001);
        self::assertSame(10.0, $width('default 10.7109375'));
        self::assertSame(0.0, $width('default 0'));
    }

    public function testMergedRangesComeInA1NotationAfterTheLastRow(): void
    {
        // The facts of excel/README.md for 06-merged.
        $sheet = Reader::open(self::fixture('excel/excel-06-merged.xlsx'))->sheet('Merged');
        try {
            $sheet->mergedRanges();
            self::fail('no exception before the rows');
        } catch (InvalidUsage) {
        }
        iterator_to_array($sheet->rows());

        $ranges = $sheet->mergedRanges();

        sort($ranges);
        self::assertSame(['A10:Z2000', 'A1:D1', 'A3:A6', 'C3:E5'], $ranges);
    }

    /** The methods of the layout of a Sheet. */
    private const LAYOUT = [
        'columnWidths', 'defaultColumnWidth', 'mergedRanges', 'frozenRows', 'frozenColumns', 'pageOrientation',
    ];

    public function testTheLayoutOfAStaleSheetThrowsAtOnce(): void
    {
        // Spec §7.2: the Core answers only for the last chosen Sheet.
        $reader = Reader::open(self::fixture('excel/merged.xlsx'));
        $stale = $reader->firstSheet();
        $reader->firstSheet();
        foreach (self::LAYOUT as $method) {
            try {
                $stale->$method();
                self::fail("no exception from $method");
            } catch (InvalidUsage $e) {
                self::assertSame('another Sheet was chosen after this one', $e->getMessage());
            }
        }
        $sheet = $reader->firstSheet();
        $reader->close();
        foreach (self::LAYOUT as $method) {
            try {
                $sheet->$method();
                self::fail("no exception from $method");
            } catch (InvalidUsage $e) {
                self::assertSame('the Reader is closed', $e->getMessage());
            }
        }
    }

    /**
     * Each Cell of `$rows` as its value, formula, hasFormula and style.
     *
     * @param array<int, list<?Cell>> $rows
     * @return array<int, list<?list<mixed>>>
     */
    private static function described(array $rows): array
    {
        return array_map(static fn(array $row): array => array_map(
            static fn(?Cell $cell): ?array => $cell === null ? null : [$cell->value, $cell->formula, $cell->hasFormula, $cell->style],
            $row,
        ), $rows);
    }

    /**
     * The content.xml of an ods with one Sheet `S` of the `$rows` XML, and the
     * automatic `$styles`.
     */
    private static function table(string $rows, string $styles = ''): string
    {
        return '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
            . 'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
            . 'xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2" '
            . 'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
            . 'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
            . "<office:automatic-styles>$styles</office:automatic-styles><office:body><office:spreadsheet><table:table table:name=\"S\">$rows</table:table>"
            . '</office:spreadsheet></office:body></office:document-content>';
    }

    /**
     * The content.xml of an ods with the `$sheets`, each a list of rows of one
     * String.
     *
     * @param array<string, list<string>> $sheets
     */
    private static function content(array $sheets): string
    {
        $tables = '';
        foreach ($sheets as $name => $rows) {
            $tables .= "<table:table table:name=\"$name\">";
            foreach ($rows as $text) {
                $tables .= '<table:table-row><table:table-cell office:value-type="string">'
                    . "<text:p>$text</text:p></table:table-cell></table:table-row>";
            }
            $tables .= '</table:table>';
        }

        return '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
            . 'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">'
            . "<office:body><office:spreadsheet>$tables</office:spreadsheet></office:body></office:document-content>";
    }

    /** The one Sheet of the csv `$text`. */
    private static function csv(string $text, bool $inferTypes = false): \CellStream\Sheet
    {
        return self::csvWith($text, new CsvOptions(inferTypes: $inferTypes));
    }

    private static function csvWith(string $text, CsvOptions $options): \CellStream\Sheet
    {
        $url = 'data://text/plain;base64,' . base64_encode($text);

        return Reader::open($url, format: Format::Csv, csv: $options)->firstSheet();
    }
}
