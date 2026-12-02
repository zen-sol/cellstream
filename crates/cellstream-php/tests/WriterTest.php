<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CsvOptions;
use CellStream\Format;
use CellStream\InvalidValue;
use CellStream\Reader;
use CellStream\Writer;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class WriterTest extends TestCase
{
    /** @return iterable<string, array{string}> */
    public static function workbookExtensions(): iterable
    {
        yield 'xlsx' => ['xlsx'];
        yield 'xls' => ['xls'];
        yield 'ods' => ['ods'];
    }

    #[DataProvider('workbookExtensions')]
    public function testTheSimpleValuesComeBackFromTheReader(string $extension): void
    {
        // Spec §7.1: null, string (never inferred), int, float, bool; the
        // keys are 0-based columns in any order (§7.2).
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('Values');
        $sheet->addRow([3 => true, 0 => 'text', 1 => '=A1', 2 => 42]);
        $sheet->addRow([1 => 2.5, 2 => null, 4 => false]);
        $writer->close();

        $rows = iterator_to_array(Reader::open($path)->sheet('Values')->rows());

        self::assertSame([1 => ['text', '=A1', 42, true], 2 => [null, 2.5, null, null, false]], $rows);
    }

    public function testAnExtensionThatNamesNoFormatNeedsItDeclared(): void
    {
        // Spec §7.2: from the extension of $path, otherwise declared.
        $path = self::temporary('dat');
        $writer = Writer::create($path, format: Format::Ods);
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame(Format::Ods, Reader::open($path)->format());
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('the extension of $path names no Format: declare it with $format');
        Writer::create(self::temporary('dat'));
    }

    public function testEachSheetStartsAtRow1(): void
    {
        // Spec §7.2: addRow writes the row after the last one of its Sheet.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $writer->addSheet('A')->addRow(['a1']);
        $second = $writer->addSheet('B');
        $second->addRow(['b1']);
        $second->addRow(['b2']);
        $writer->close();

        $reader = Reader::open($path);
        self::assertSame([1 => ['a1']], iterator_to_array($reader->sheet('A')->rows()));
        self::assertSame([1 => ['b1'], 2 => ['b2']], iterator_to_array($reader->sheet('B')->rows()));
    }

    public function testACsvIsWrittenWithItsOptions(): void
    {
        // Spec §7.2, §9.4: the CsvOptions of create, checked as for reading.
        $path = self::temporary('csv');
        $writer = Writer::create($path, csv: new CsvOptions(delimiter: ';', lineEnding: "\n"));
        $writer->addSheet('S')->addRow([0 => 'a;b', 2 => 1.5, 1 => true]);
        $writer->close();

        self::assertSame("\"a;b\";TRUE;1.5\n", file_get_contents($path));
        $this->expectException(\ValueError::class);
        Writer::create(self::temporary('csv'), csv: new CsvOptions(lineEnding: ';'));
    }

    public function testAStringThatIsNotUtf8IsAnInvalidValue(): void
    {
        // Spec §7.1 (7.13a, user decision): the Core takes only UTF-8.
        $writer = Writer::create(self::temporary('xlsx'));
        try {
            $writer->addSheet("\xff");
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame('the name of a Sheet is not UTF-8', $e->getMessage());
        }
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('a string is not UTF-8');
        $writer->addSheet('S')->addRow(["caf\xe9"]);
    }

    public function testAWriterComesOnlyFromCreate(): void
    {
        // Spec §7.2 (7.10): new throws the \Exception of ext-php-rs.
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');
        new Writer();
    }

    private static function temporary(string $extension): string
    {
        $path = sys_get_temp_dir() . '/cellstream-' . uniqid() . ".$extension";
        register_shutdown_function(static fn() => @unlink($path));

        return $path;
    }
}
