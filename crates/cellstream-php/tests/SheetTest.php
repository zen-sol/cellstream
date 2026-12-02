<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Cell;
use CellStream\CorruptWorkbook;
use CellStream\CsvOptions;
use CellStream\ErrorValue;
use CellStream\Format;
use CellStream\InvalidUsage;
use CellStream\Reader;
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
        unlink($path);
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
        $url = 'data://text/plain;base64,' . base64_encode($text);

        return Reader::open($url, format: Format::Csv, csv: new CsvOptions(inferTypes: $inferTypes))->firstSheet();
    }
}
