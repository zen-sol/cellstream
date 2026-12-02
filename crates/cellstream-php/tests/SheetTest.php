<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CorruptWorkbook;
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
        // Spec §7.2.
        $sheet = self::csv("a\n");
        iterator_to_array($sheet->rows());

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the rows of a Sheet can be read only once');
        $sheet->rows();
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
    private static function csv(string $text): \CellStream\Sheet
    {
        return Reader::open('data://text/plain;base64,' . base64_encode($text), format: Format::Csv)->firstSheet();
    }
}
