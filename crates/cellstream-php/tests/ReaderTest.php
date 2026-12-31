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
use CellStream\SheetKind;
use CellStream\SheetVisibility;
use CellStream\UnreadContent;
use CellStream\UnsupportedFormat;
use CellStream\WrongPassword;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\RequiresOperatingSystemFamily;
use PHPUnit\Framework\TestCase;

final class ReaderTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    public function testAPathIsOpenedAndItsFormatRecognisedFromTheContent(): void
    {
        // Spec §7.2: from the content, never from the extension.
        $reader = Reader::open(self::fixture('excel/sheets.xlsx'));

        self::assertSame(Format::Xlsx, $reader->format());
    }

    #[RequiresOperatingSystemFamily('Windows')]
    public function testAFileUrlWithADriveOpensTheFileOnWindows(): void
    {
        $file = self::temporaryPath('.csv');
        file_put_contents($file, "a\n");
        $url = 'file:///' . str_replace('\\', '/', $file);

        try {
            $rows = iterator_to_array(Reader::open($url, format: Format::Csv)->firstSheet()->rows());
        } finally {
            unlink($file);
        }

        self::assertSame([1 => ['a']], $rows);
    }

    #[RequiresOperatingSystemFamily('Windows')]
    public function testAPathThatIsNotUtf8IsAnIoFailureOnWindows(): void
    {
        $this->expectException(IoFailure::class);

        Reader::open("caf\xE9.xlsx");
    }

    public function testAnErrorOfTheCoreIsItsExceptionThrownFromTheCaller(): void
    {
        // Spec §8.5: the class from the ErrorKind; file, line and trace of
        // the PHP caller, which #[php_class] alone leaves empty (§7.3).
        $path = __DIR__ . '/nowhere.xlsx';
        $line = __LINE__ + 2;
        try {
            Reader::open($path);
            self::fail('no exception');
        } catch (IoFailure $e) {
            self::assertSame("cannot open '$path'", $e->getMessage());
            self::assertSame(__FILE__, $e->getFile());
            self::assertSame($line, $e->getLine());
            self::assertSame('open', $e->getTrace()[0]['function'] ?? null);
            self::assertSame(__FUNCTION__, $e->getTrace()[1]['function'] ?? null);
            self::assertNull($e->getPrevious());
            self::assertNull($e->getPart());
        }
    }

    public function testAnErrorUnderAnInternalCallbackHasTheLineOfThePhpCaller(): void
    {
        // Spec §8.5: as a native exception, the innermost frame with a file.
        $line = __LINE__ + 2;
        try {
            array_map([Reader::class, 'open'], ['/nowhere/a.xlsx']);
            self::fail('no exception');
        } catch (IoFailure $e) {
            self::assertSame(__FILE__, $e->getFile());
            self::assertSame($line, $e->getLine());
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
        $this->expectExceptionMessage('the options declare Xls, not Xlsx');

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

    public function testTheFirstSheetIsAtIndex0WhateverItsKind(): void
    {
        // Spec §7.2 (#738 9.9 R8): index 0, not the first Worksheet.
        $sheet = Reader::open(self::fixture('excel/sheet-kinds.xlsx'))->firstSheet();

        self::assertSame(['work1', 0, SheetKind::Worksheet], [$sheet->name, $sheet->index, $sheet->kind]);
    }

    public function testTheActiveSheetIsTheOneOpenWhenTheFileWasSaved(): void
    {
        // Spec §6 (#827 11.12a): Excel does not say it in an ods.
        $active = [];
        foreach (['xlsx', 'xls', 'ods'] as $format) {
            $reader = Reader::open(self::fixture("excel/formulas.$format"));
            $sheet = $reader->activeSheet();
            $active[$format] = $sheet->index;
            self::assertSame($reader->sheetNames()[$sheet->index], $sheet->name);
            self::assertNotSame([], iterator_to_array($sheet->rows()));
        }

        self::assertSame(['xlsx' => 1, 'xls' => 1, 'ods' => 0], $active);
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

    /** @return iterable<string, array{string, SheetKind}> */
    public static function sheetKindFixtures(): iterable
    {
        // Excel saves the Excel 4 macro sheet of an xlsx as a worksheet
        // (tests/files/excel/README.md, "Ordine e tipo delle schede").
        yield 'xlsx' => ['excel/sheet-kinds.xlsx', SheetKind::Worksheet];
        yield 'xlsm' => ['excel/sheet-kinds.xlsm', SheetKind::MacroSheet];
        yield 'xls' => ['excel/sheet-kinds.xls', SheetKind::MacroSheet];
    }

    #[DataProvider('sheetKindFixtures')]
    public function testSheetsHaveTheirKindAndOnlyAWorksheetHasRows(string $file, SheetKind $macro4): void
    {
        // Spec §6, §7 (#738 9.6, #172): a Sheet that is not a Worksheet has no rows.
        $sheets = [];
        foreach (Reader::open(self::fixture($file))->sheets() as $sheet) {
            $sheets[] = [$sheet->name, $sheet->kind, count(iterator_to_array($sheet->rows())) > 0];
        }

        self::assertSame([
            ['work1', SheetKind::Worksheet, true],
            ['chart', SheetKind::Chartsheet, false],
            ['dialog', SheetKind::DialogSheet, false],
            ['macro4', $macro4, $macro4 === SheetKind::Worksheet],
            ['work2', SheetKind::Worksheet, true],
        ], $sheets);
    }

    public function testACsvSheetIsAWorksheet(): void
    {
        // Spec §6: ods and csv always give Worksheet.
        $url = 'data://text/plain;base64,' . base64_encode("a\n");

        self::assertSame(SheetKind::Worksheet, Reader::open($url, format: Format::Csv)->firstSheet()->kind);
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

    public function testTheUnreadContentsAreCountedWhileTheRowsAreRead(): void
    {
        // Spec §6: the numbers of `make-fixtures.ps1`; the reading goes on.
        $expected = [
            [UnreadContent::Image, 4],
            [UnreadContent::Chart, 3],
            [UnreadContent::Comment, 3],
            [UnreadContent::PivotTable, 2],
            [UnreadContent::DataValidation, 3],
            [UnreadContent::ConditionalFormat, 5],
            [UnreadContent::Table, 1],
            [UnreadContent::DefinedName, 3],
        ];
        $file = self::fixture('excel/unread-contents.xlsx');
        $rows = iterator_to_array(Reader::open($file)->firstSheet()->rows());

        $reader = Reader::open($file);
        $read = [];
        foreach ($reader->firstSheet()->rows() as $number => $row) {
            self::assertSame($expected, $reader->unreadContents());
            $read[$number] = $row;
        }

        self::assertCount(5, $rows);
        self::assertSame($rows, $read);
    }

    public function testTheMacrosAreAnUnreadContentAndACsvHasNone(): void
    {
        $macros = Reader::open(self::fixture('excel/macro.xlsm'))->unreadContents();
        self::assertSame([[UnreadContent::Macro, 1]], $macros);

        $csv = Reader::open('data://text/plain,a', format: Format::Csv);
        self::assertSame([], $csv->unreadContents());
    }

    public function testAMissingPartMakesTheUnreadContentsCorruptAndTheReaderGoesOn(): void
    {
        // Spec §6, §8.2: this ods has no manifest, which tells the charts.
        $path = self::ods([]);
        $reader = Reader::open($path);

        try {
            $reader->unreadContents();
            self::fail('no exception');
        } catch (CorruptWorkbook $e) {
            self::assertSame('META-INF/manifest.xml', $e->getPart());
        }
        self::assertSame([], iterator_to_array($reader->firstSheet()->rows()));
        unlink($path);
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
        yield 'unreadContents' => [static fn(Reader $reader) => $reader->unreadContents()];
        yield 'sheet' => [static fn(Reader $reader) => $reader->sheet(0)];
        yield 'firstSheet' => [static fn(Reader $reader) => $reader->firstSheet()];
        yield 'activeSheet' => [static fn(Reader $reader) => $reader->activeSheet()];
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

    public function testAnEmptyPasswordToReadCountsAsNotGiven(): void
    {
        // Spec §9.5 (#32, user decision): missing, so not `WrongPassword`.
        try {
            Reader::open(self::fixture('excel/protection-encrypted.xlsx'), password: '');
            self::fail('no exception');
        } catch (EncryptedWorkbook $e) {
            self::assertSame(EncryptedWorkbook::class, $e::class);
        }
    }

    /** @return iterable<string, array{string, Format, string}> */
    public static function encrypted(): iterable
    {
        yield 'xls' => ['excel/protection-encrypted.xls', Format::Xls, 'cellstream'];
        yield 'xlsx' => ['excel/protection-encrypted.xlsx', Format::Xlsx, 'cellstream'];
        yield 'ods' => ['libreoffice/encrypted/argon2id.ods', Format::Ods, 'pàss€1'];
    }

    #[DataProvider('encrypted')]
    public function testAnEncryptedWorkbookOpensOnlyWithItsPassword(string $name, Format $format, string $password): void
    {
        // Spec §8.5, §9.5 (#32, user decision).
        $path = self::fixture($name);

        self::assertSame($format, Reader::open($path, password: $password)->format());

        $this->expectException(WrongPassword::class);
        Reader::open($path, password: 'Cellstream');
    }

    public function testAPasswordForAWorkbookInClearIsIgnored(): void
    {
        // Spec §9.5 (#32, user decision): as Excel does.
        $reader = Reader::open(self::fixture('excel/values.xlsx'), password: 'any');

        self::assertSame(Format::Xlsx, $reader->format());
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

    /** @return iterable<string, array{string, Format}> */
    public static function zippedFixtures(): iterable
    {
        yield 'xlsx' => ['excel/sheets.xlsx', Format::Xlsx];
        yield 'ods' => ['libreoffice/sheets.ods', Format::Ods];
    }

    #[DataProvider('zippedFixtures')]
    public function testABase64DataUrlIsReadLikeItsFile(string $name, Format $format): void
    {
        // Spec §7.2 and #460: base64 without an API of its own.
        $path = self::fixture($name);

        $reader = Reader::open('data://application/octet-stream;base64,' . base64_encode((string) file_get_contents($path)));

        self::assertSame($format, $reader->format());
        self::assertSame(self::everyRow(Reader::open($path)), self::everyRow($reader));
    }

    /** @return array<int, array<int, array<int, mixed>>> */
    private static function everyRow(Reader $reader): array
    {
        $rows = [];
        foreach ($reader->sheets() as $index => $sheet) {
            $rows[$index] = iterator_to_array($sheet->rows());
        }

        return $rows;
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

    public function testATemporaryDirectoryWithANulByteIsAValueError(): void
    {
        // Spec §7.2: $tempDir as $path.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('$tempDir must not contain any null bytes');

        Reader::open(self::fixture('excel/sheets.xlsx'), tempDir: "/tmp/a\0b");
    }

    /** @return iterable<string, array{string, list<string>}> */
    public static function temporaryDirectoriesOutsideOpenBasedir(): iterable
    {
        yield '$tempDir' => ["tempDir: '/etc'", []];
        yield 'cellstream.temp_dir' => ['', ['cellstream.temp_dir=/etc']];
    }

    /** @param list<string> $ini */
    #[DataProvider('temporaryDirectoriesOutsideOpenBasedir')]
    public function testATemporaryDirectoryOutsideOpenBasedirIsAnIoFailure(string $argument, array $ini): void
    {
        $allowed = sys_get_temp_dir();

        $output = self::php(<<<PHP
            try {
                CellStream\\Reader::open('php://stdin', $argument);
            } catch (CellStream\\IoFailure \$e) {
                echo get_class(\$e), ': ', \$e->getMessage(), "\\n";
            }
            PHP, ["open_basedir=$allowed", ...$ini], 'a,b');

        // Spec §7.2 (Q5), as for $path.
        self::assertStringContainsString('open_basedir restriction in effect. File(/etc)', $output);
        self::assertStringContainsString('CellStream\IoFailure: /etc is outside open_basedir', $output);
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
}
