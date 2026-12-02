<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CorruptWorkbook;
use CellStream\CsvOptions;
use CellStream\EncryptedWorkbook;
use CellStream\Format;
use CellStream\InvalidUsage;
use CellStream\IoFailure;
use CellStream\MemoryBudgetExceeded;
use CellStream\Reader;
use CellStream\SheetVisibility;
use CellStream\UnsupportedFormat;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class ReaderTest extends TestCase
{
    use RunsPhp;

    public function testAPathIsOpenedAndItsFormatRecognisedFromTheContent(): void
    {
        // Spec §7.2: from the content, never from the extension.
        $reader = Reader::open(self::fixture('excel/sheets.xlsx'));

        self::assertSame(Format::Xlsx, $reader->format());
    }

    public function testAnErrorOfTheCoreIsItsExceptionThrownFromTheCaller(): void
    {
        // Spec §8.5: the class from the ErrorKind; file, line and trace of
        // the PHP caller, which #[php_class] alone leaves empty (§7.3).
        $line = __LINE__ + 2;
        try {
            Reader::open('/nowhere/a.xlsx');
            self::fail('no exception');
        } catch (IoFailure $e) {
            self::assertSame("cannot open '/nowhere/a.xlsx'", $e->getMessage());
            self::assertSame(__FILE__, $e->getFile());
            self::assertSame($line, $e->getLine());
            self::assertSame('open', $e->getTrace()[0]['function'] ?? null);
            self::assertSame(__FUNCTION__, $e->getTrace()[1]['function'] ?? null);
            self::assertNull($e->getPrevious());
            self::assertNull($e->getPart());
        }
    }

    public function testACsvIsReadOnlyWhenDeclared(): void
    {
        // Spec §7.2.
        $path = self::fixture('excel/values-utf8.csv');

        self::assertSame(Format::Csv, Reader::open($path, format: Format::Csv)->format());
        $this->expectException(UnsupportedFormat::class);
        Reader::open($path);
    }

    public function testAFormatOtherThanTheContentIsInvalidUsage(): void
    {
        // Spec §7.2 (7.10, user decision): the Usage of the Core.
        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the format is declared as Xls but the content is Xlsx');

        Reader::open(self::fixture('excel/sheets.xlsx'), format: Format::Xls);
    }

    /** @return iterable<string, array{int}> */
    public static function smallBudgets(): iterable
    {
        yield 'below 1 MiB' => [1024 * 1024 - 1];
        yield 'negative' => [-1];
    }

    #[DataProvider('smallBudgets')]
    public function testAMemoryBudgetBelow1MiBIsAValueError(int $bytes): void
    {
        // Spec §7.2: an invalid option, never the InvalidUsage of the Core.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage("\$memoryBudget must be at least 1048576 bytes, $bytes given");

        Reader::open(self::fixture('excel/sheets.xlsx'), memoryBudget: $bytes);
    }

    public function testWithoutTheArgumentTheMemoryBudgetComesFromTheIni(): void
    {
        // Spec §7.2 (Q4): checked when opening, naming the setting.
        ini_set('cellstream.memory_budget', '1K');
        try {
            $this->expectException(\ValueError::class);
            $this->expectExceptionMessage('cellstream.memory_budget must be a quantity of at least 1M, "1K" given');

            Reader::open(self::fixture('excel/sheets.xlsx'));
        } finally {
            ini_restore('cellstream.memory_budget');
        }
    }

    public function testTheArgumentWinsOverTheIni(): void
    {
        ini_set('cellstream.memory_budget', '1K');
        try {
            $reader = Reader::open(self::fixture('excel/sheets.xlsx'), memoryBudget: 1024 * 1024);
        } finally {
            ini_restore('cellstream.memory_budget');
        }

        self::assertSame(Format::Xlsx, $reader->format());
    }

    public function testInvalidCsvOptionsAreAValueErrorWhenOpening(): void
    {
        // Spec §7.2 (Q7), §9.4.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('CsvOptions::$delimiter must be one ASCII character, 2 bytes given');

        Reader::open(self::fixture('excel/values-utf8.csv'), format: Format::Csv, csv: new CsvOptions(delimiter: ';;'));
    }

    public function testSheetNamesAreInTheOrderOfTheWorkbook(): void
    {
        // Spec §7: hidden and very hidden too (fixture README).
        $reader = Reader::open(self::fixture('excel/sheets.xls'));

        self::assertSame(
            ['first', 'Foglio con spazi', 'àèé 日本', 'empty', 'hidden', 'veryhidden', 'corner'],
            $reader->sheetNames(),
        );
    }

    public function testASheetIsChosenByIndexOrByNameInAnyCase(): void
    {
        // Spec §6, §7: the name of the Workbook, the 0-based index.
        $reader = Reader::open(self::fixture('excel/sheets.xls'));

        $sheet = $reader->sheet('VERYHIDDEN');

        self::assertSame('veryhidden', $sheet->name);
        self::assertSame(5, $sheet->index);
        self::assertSame(SheetVisibility::VeryHidden, $sheet->visibility);
        self::assertSame('Foglio con spazi', $reader->sheet(1)->name);
    }

    /** @return iterable<string, array{string|int, string}> */
    public static function missingSheets(): iterable
    {
        yield 'name' => ['nope', 'the Workbook has no Sheet named "nope" among its 7 Sheets'];
        yield 'index past the end' => [7, 'the Workbook has no Sheet at index 7 among its 7 Sheets'];
        yield 'negative index' => [-1, 'the Workbook has no Sheet at index -1'];
    }

    #[DataProvider('missingSheets')]
    public function testASheetThatDoesNotExistIsInvalidUsage(string|int $nameOrIndex, string $message): void
    {
        // Spec §7: the Usage of the Core, which does not poison (§8.2).
        $reader = Reader::open(self::fixture('excel/sheets.xls'));
        try {
            $reader->sheet($nameOrIndex);
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertSame($message, $e->getMessage());
        }

        self::assertSame('corner', $reader->sheet(6)->name);
    }

    public function testASheetIsNamedByAStringOrAnInt(): void
    {
        $this->expectException(\TypeError::class);

        // @phpstan-ignore argument.type
        Reader::open(self::fixture('excel/sheets.xls'))->sheet(1.0);
    }

    public function testTheFirstSheetIsTheSheetAtIndex0(): void
    {
        $sheet = Reader::open(self::fixture('excel/sheets.xls'))->firstSheet();

        self::assertSame(['first', 0], [$sheet->name, $sheet->index]);
    }

    public function testSheetsComeInTheirOrderKeyedByIndex(): void
    {
        // Spec §7: hidden and very hidden too.
        $reader = Reader::open(self::fixture('excel/sheets.xls'));

        $sheets = [];
        foreach ($reader->sheets() as $index => $sheet) {
            $sheets[$index] = [$sheet->name, $sheet->visibility];
        }

        self::assertSame([
            ['first', SheetVisibility::Visible],
            ['Foglio con spazi', SheetVisibility::Visible],
            ['àèé 日本', SheetVisibility::Visible],
            ['empty', SheetVisibility::Visible],
            ['hidden', SheetVisibility::Hidden],
            ['veryhidden', SheetVisibility::VeryHidden],
            ['corner', SheetVisibility::Visible],
        ], $sheets);
    }

    public function testSheetsRewindsLikeAGenerator(): void
    {
        // Spec §7 (Q2): rewind() before the first next() does nothing.
        $sheets = Reader::open(self::fixture('excel/sheets.xls'))->sheets();
        $sheets->rewind();
        $sheets->rewind();
        self::assertSame('first', $sheets->current()->name);
        $sheets->next();
        self::assertSame(1, $sheets->key());

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the iteration cannot go back');
        $sheets->rewind();
    }

    public function testPropertiesHaveTheirDatesAsDateTimeImmutableInUtc(): void
    {
        // Spec §5.6, §7.1: the values of the Core test excel_properties_are_read.
        $properties = Reader::open(self::fixture('excel/excel-01-properties.xlsx'))->properties();

        self::assertSame('Titolo è € 日本語', $properties->title);
        self::assertSame('Oggetto con emoji 😀', $properties->subject);
        self::assertSame('Autore Àccentato', $properties->author);
        self::assertSame('uno, due, tre', $properties->keywords);
        self::assertSame("Descrizione\nsu due righe", $properties->description);
        self::assertSame('cellstream', $properties->lastModifiedBy);
        self::assertInstanceOf(\DateTimeImmutable::class, $properties->created);
        self::assertSame(1_709_296_496, $properties->created->getTimestamp());
        self::assertSame('UTC', $properties->created->getTimezone()->getName());
        self::assertSame('2026-11-20 18:25:00', $properties->modified?->format('Y-m-d H:i:s'));
    }

    public function testBrokenPropertiesAreCorruptWithTheirPartAndTheReaderGoesOn(): void
    {
        // Spec §5.6, §8.2: Corrupt from properties() does not poison.
        $path = self::ods(['meta.xml' => '<office:document-meta']);
        $reader = Reader::open($path);

        try {
            $reader->properties();
            self::fail('no exception');
        } catch (CorruptWorkbook $e) {
            self::assertSame('meta.xml', $e->getPart());
            self::assertNull($e->getSheet());
            self::assertSame(__FILE__, $e->getFile());
        }
        self::assertSame(['S'], $reader->sheetNames());
        unlink($path);
    }

    public function testAPoisonedReaderIsInvalidUsageWithTheOriginalErrorAsPrevious(): void
    {
        // Spec §8.2, §8.5: a title larger than the Memory Budget poisons.
        $meta = '<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>'
            . str_repeat('a', 2 * 1024 * 1024) . '</dc:title></office:meta></office:document-meta>';
        $path = self::ods(['meta.xml' => $meta]);
        $reader = Reader::open($path, memoryBudget: 1024 * 1024);
        try {
            $reader->properties();
            self::fail('no exception');
        } catch (MemoryBudgetExceeded $original) {
        }

        try {
            $reader->sheetNames();
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertSame('the object is unusable after an earlier error', $e->getMessage());
            $previous = $e->getPrevious();
            self::assertInstanceOf(MemoryBudgetExceeded::class, $previous);
            self::assertSame($original->getMessage(), $previous->getMessage());
            self::assertSame($original->getPart(), $previous->getPart());
        }
        unlink($path);
    }

    /** @return iterable<string, array{\Closure(Reader): mixed}> */
    public static function methods(): iterable
    {
        yield 'format' => [static fn(Reader $reader) => $reader->format()];
        yield 'sheetNames' => [static fn(Reader $reader) => $reader->sheetNames()];
        yield 'properties' => [static fn(Reader $reader) => $reader->properties()];
        yield 'sheet' => [static fn(Reader $reader) => $reader->sheet(0)];
        yield 'firstSheet' => [static fn(Reader $reader) => $reader->firstSheet()];
        yield 'sheets' => [static fn(Reader $reader) => $reader->sheets()];
    }

    /** @param \Closure(Reader): mixed $method */
    #[DataProvider('methods')]
    public function testAfterCloseEveryOtherMethodIsInvalidUsage(\Closure $method): void
    {
        // Spec §7.2 (Q8).
        $reader = Reader::open(self::fixture('excel/sheets.xlsx'));
        $reader->close();

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the Reader is closed');

        $method($reader);
    }

    public function testAReaderComesOnlyFromOpen(): void
    {
        // Spec §7.2 (7.10, user decision): the constructor of ext-php-rs.
        $this->expectException(\Exception::class);
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');

        new Reader();
    }

    public function testASecondCloseDoesNothing(): void
    {
        $reader = Reader::open(self::fixture('excel/sheets.xlsx'));
        $reader->close();

        $reader->close();

        $this->expectNotToPerformAssertions();
    }

    /** @return iterable<string, array{string, class-string<\Throwable>}> */
    public static function unreadable(): iterable
    {
        // Spec §7.2, §8.5.
        yield 'not a Workbook' => ['excel/README.md', UnsupportedFormat::class];
        yield 'encrypted' => ['excel/protection-encrypted.xlsx', EncryptedWorkbook::class];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('unreadable')]
    public function testAWorkbookThatCannotBeOpenedThrowsTheClassOfItsKind(string $name, string $class): void
    {
        $this->expectException($class);

        Reader::open(self::fixture($name));
    }

    public function testAPathOutsideOpenBasedirIsAnIoFailureAfterTheWarningOfPhp(): void
    {
        $allowed = sys_get_temp_dir();

        $output = self::php(<<<'PHP'
            try {
                CellStream\Reader::open('/etc/hostname');
            } catch (CellStream\IoFailure $e) {
                echo get_class($e), ': ', $e->getMessage(), ' at line ', $e->getLine(), "\n";
            }
            PHP, ["open_basedir=$allowed"]);

        // Spec §7.2 (Q5).
        self::assertStringContainsString('open_basedir restriction in effect. File(/etc/hostname)', $output);
        self::assertStringContainsString('CellStream\IoFailure: /etc/hostname is outside open_basedir at line 2', $output);
    }

    public function testAUrlIsReadThroughTheStreamsOfPhp(): void
    {
        // Spec §7.2 and #460: base64 without an API of its own.
        $xlsx = (string) file_get_contents(self::fixture('excel/sheets.xlsx'));

        $reader = Reader::open('data://application/octet-stream;base64,' . base64_encode($xlsx));

        self::assertSame(Format::Xlsx, $reader->format());
    }

    public function testAUrlThatCannotSeekIsSpooledInTheTemporaryDirectory(): void
    {
        // Spec §7.2: php://stdin from a pipe; the copy leaves no file behind.
        $dir = self::emptyDirectory();
        $xlsx = (string) file_get_contents(self::fixture('excel/sheets.xlsx'));

        $output = self::php(<<<'PHP'
            echo CellStream\Reader::open('php://stdin')->format()->value;
            PHP, ["cellstream.temp_dir=$dir"], $xlsx);

        self::assertSame('xlsx', $output);
        self::assertSame([], array_diff((array) scandir($dir), ['.', '..']));
        rmdir($dir);
    }

    public function testATemporaryDirectoryThatDoesNotExistIsAnIoFailureOfTheSpool(): void
    {
        // Spec §10.3: cellstream never creates it.
        $output = self::php(<<<'PHP'
            try {
                CellStream\Reader::open('php://stdin', tempDir: '/nowhere');
            } catch (CellStream\IoFailure $e) {
                echo get_class($e);
            }
            PHP, [], 'a,b');

        self::assertSame('CellStream\IoFailure', $output);
    }

    public function testAUrlThatCannotBeOpenedIsAnIoFailureAfterTheWarningOfPhp(): void
    {
        error_clear_last();
        try {
            @Reader::open('php://filter/resource=/nowhere/a.xlsx');
            self::fail('no exception');
        } catch (IoFailure $e) {
            self::assertSame('cannot open php://filter/resource=/nowhere/a.xlsx', $e->getMessage());
        }

        self::assertStringContainsString('Failed to open stream', error_get_last()['message'] ?? '');
    }

    /**
     * A temporary ods with one empty Sheet `S` and the other `$parts`, in a
     * ZIP of stored entries: PHP has no zip extension here.
     *
     * @param array<string, string> $parts
     */
    private static function ods(array $parts): string
    {
        $content = '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet>'
            . '<table:table table:name="S"/></office:spreadsheet></office:body></office:document-content>';
        $parts = ['mimetype' => 'application/vnd.oasis.opendocument.spreadsheet', 'content.xml' => $content] + $parts;
        $zip = '';
        $directory = '';
        foreach ($parts as $name => $data) {
            // Version 2.0, no flags, stored, no time; CRC, sizes, name length.
            $fields = pack('vvvvvVVVv', 20, 0, 0, 0, 0, crc32($data), strlen($data), strlen($data), strlen($name));
            $directory .= "PK\x01\x02" . pack('v', 20) . $fields . pack('vvvvVV', 0, 0, 0, 0, 0, strlen($zip)) . $name;
            $zip .= "PK\x03\x04" . $fields . pack('v', 0) . $name . $data;
        }
        $zip .= $directory . "PK\x05\x06" . pack('vvvvVVv', 0, 0, count($parts), count($parts), strlen($directory), strlen($zip), 0);
        $path = (string) tempnam(sys_get_temp_dir(), 'cellstream');
        file_put_contents($path, $zip);

        return $path;
    }

    private static function emptyDirectory(): string
    {
        $dir = sys_get_temp_dir() . '/cellstream-' . bin2hex(random_bytes(8));
        mkdir($dir);

        return $dir;
    }

    /** A file saved by Excel desktop or converted by LibreOffice. */
    private static function fixture(string $name): string
    {
        return __DIR__ . "/../../cellstream/tests/files/$name";
    }
}
