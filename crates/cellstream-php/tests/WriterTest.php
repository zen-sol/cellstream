<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\ArrayKind;
use CellStream\Border;
use CellStream\BorderStyle;
use CellStream\Borders;
use CellStream\Cell;
use CellStream\CsvOptions;
use CellStream\Diagonal;
use CellStream\DiagonalDirection;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\Format;
use CellStream\HAlign;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\IoFailure;
use CellStream\LimitExceeded;
use CellStream\PageOrientation;
use CellStream\Reader;
use CellStream\RichText;
use CellStream\Script;
use CellStream\SheetVisibility;
use CellStream\SheetWriter;
use CellStream\Style;
use CellStream\StyleFidelity;
use CellStream\TextRun;
use CellStream\Underline;
use CellStream\Writer;
use CellStream\WrongPassword;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\Attributes\RequiresPhpExtension;
use PHPUnit\Framework\TestCase;

use function CellStream\Internal\panic_in;
use function CellStream\Internal\row_written;

final class WriterTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    /** Closed by tearDown(), for a test that ends on an exception. */
    private ?Writer $writer = null;

    protected function tearDown(): void
    {
        // Left open, it would warn from __destruct (§7.2).
        $this->writer?->close();
    }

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

    #[DataProvider('workbookExtensions')]
    public function testThePropertiesComeBackFromTheReaderWithTheInstantOfTheirDates(string $extension): void
    {
        // Spec §5.6, §7.1: a date is its instant, getTimestamp() (7.14a,
        // user decision), and comes back in UTC.
        $path = self::temporary($extension);
        $created = new \DateTimeImmutable('2026-12-02 10:30:00', new \DateTimeZone('Europe/Rome'));
        $writer = Writer::create($path, properties: new DocumentProperties(
            title: 'Titolo è €',
            author: 'Autore',
            created: $created,
        ));
        $writer->addSheet('S');
        $writer->close();

        $properties = Reader::open($path)->properties();

        self::assertSame('Titolo è €', $properties->title);
        self::assertSame('Autore', $properties->author);
        self::assertNull($properties->subject);
        self::assertSame('2026-12-02 09:30:00', $properties->created?->format('Y-m-d H:i:s'));
    }

    #[DataProvider('workbookExtensions')]
    public function testTheCustomPropertiesComeBackFromTheReader(string $extension): void
    {
        // Spec §5.6, §7.1: a whole number is an int, a date its instant in
        // UTC; a numeric name is an int key.
        $path = self::temporary($extension);
        $flag = true;
        $date = new \DateTimeImmutable('2026-12-02 10:30:00', new \DateTimeZone('Europe/Rome'));
        $custom = ['Text è' => 'à €', 'Empty' => '', 'Int' => 42, 'Whole' => 3.0, 'Float' => 0.1, 'Bool' => &$flag, 7 => false];
        $writer = Writer::create($path, properties: new DocumentProperties(custom: [...$custom, 'Date' => $date]));
        $writer->addSheet('S');
        $writer->close();

        $read = Reader::open($path)->properties()->custom;

        $date = array_pop($read);
        self::assertInstanceOf(\DateTimeImmutable::class, $date);
        self::assertSame('2026-12-02 09:30:00 UTC', $date->format('Y-m-d H:i:s e'));
        self::assertSame(
            ['Text è' => 'à €', 'Empty' => '', 'Int' => 42, 'Whole' => 3, 'Float' => 0.1, 'Bool' => true, 0 => false],
            $read,
        );
    }

    #[DataProvider('workbookExtensions')]
    public function testTheOfficePropertiesComeBackFromTheReader(string $extension): void
    {
        // Spec §5.6: also in ods, which holds them among the custom ones.
        $path = self::temporary($extension);
        $written = new DocumentProperties(
            category: 'Cat è',
            manager: '',
            company: 'Rossi & C.',
            status: 'Draft',
            custom: ['n' => 1],
        );
        $writer = Writer::create($path, properties: $written);
        $writer->addSheet('S');
        $writer->close();

        $read = Reader::open($path)->properties();

        self::assertSame(
            ['Cat è', '', 'Rossi & C.', 'Draft', ['n' => 1]],
            [$read->category, $read->manager, $read->company, $read->status, $read->custom],
        );
    }

    public function testACustomPropertyWithTheNameOfTheCompanyInOdsIsAnInvalidValue(): void
    {
        // Spec §5.6: in ods the two would be the same.
        $properties = new DocumentProperties(company: 'C', custom: ['Company' => 'other']);

        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('custom document property "Company" has the name of the property company in this File Format');
        Writer::create(self::temporary('ods'), properties: $properties);
    }

    #[DataProvider('workbookExtensions')]
    public function testANullCustomPropertyIsNotSet(string $extension): void
    {
        // Spec §7.1: as for a null title, also with a name another one has.
        $path = self::temporary($extension);
        $null = null;
        $custom = ['A' => null, 'n' => 1, 'N' => null, 'R' => &$null];
        $writer = Writer::create($path, properties: new DocumentProperties(custom: $custom));
        $writer->addSheet('S');
        $writer->close();

        self::assertSame(['n' => 1], Reader::open($path)->properties()->custom);
    }

    /** @return iterable<string, array{array<array-key, mixed>, class-string<\Throwable>, string}> */
    public static function wrongCustomProperties(): iterable
    {
        $types = 'is not a string, an int, a float, a bool or a DateTimeInterface';
        yield 'array' => [['n' => []], \TypeError::class, "DocumentProperties::\$custom[\"n\"] $types"];
        yield 'object' => [['n' => new \stdClass()], \TypeError::class, "DocumentProperties::\$custom[\"n\"] $types"];
        yield 'text' => [['n' => "\xe9"], InvalidValue::class, 'DocumentProperties::$custom["n"] is not UTF-8'];
        yield 'name' => [["\xe9" => 1], InvalidValue::class, 'a key of DocumentProperties::$custom is not UTF-8'];
        yield 'int' => [['n' => 2 ** 53 + 1], InvalidValue::class, 'the int 9007199254740993 is beyond ±2^53'];
        yield 'NAN' => [['n' => \NAN], InvalidValue::class, 'custom document property "n" is not a finite number'];
        yield 'case' => [['n' => 1, 'N' => 2], InvalidValue::class, 'custom document property "N" has the name of another, regardless of case'];
    }

    /**
     * @param array<array-key, mixed> $custom
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('wrongCustomProperties')]
    public function testAWrongCustomPropertyIsAnErrorOfCreate(array $custom, string $class, string $message): void
    {
        $path = self::temporary('xlsx');
        // @phpstan-ignore argument.type
        $properties = new DocumentProperties(custom: $custom);

        try {
            Writer::create($path, properties: $properties);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertSame([$class, $message], [$e::class, $e->getMessage()]);
        }
        self::assertFileDoesNotExist($path);
    }

    /** @return iterable<string, array{string}> */
    public static function propertyStrings(): iterable
    {
        foreach ([
            'title', 'subject', 'author', 'keywords', 'description', 'lastModifiedBy',
            'category', 'manager', 'company', 'status',
        ] as $name) {
            yield $name => [$name];
        }
    }

    #[DataProvider('propertyStrings')]
    public function testAPropertyThatIsNotUtf8IsAnInvalidValueOfCreate(string $name): void
    {
        // Spec §7.1 (7.16 R9, user decision): the object keeps the bytes.
        $properties = new DocumentProperties(...[$name => "caf\xe9"]);
        self::assertSame("caf\xe9", $properties->{$name});
        $path = self::temporary('xlsx');

        try {
            Writer::create($path, properties: $properties);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame("DocumentProperties::\${$name} is not UTF-8", $e->getMessage());
        }
        self::assertFileDoesNotExist($path);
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

    public function testADeclaredFormatWinsOverTheExtension(): void
    {
        // Spec §7.2 (7.16 R10, user decision): create('a.csv', format: Format::Xlsx) writes an xlsx.
        $path = self::temporary('csv');
        $writer = Writer::create($path, format: Format::Xlsx);
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame(Format::Xlsx, Reader::open($path)->format());
    }

    public function testTheExtensionIgnoresCase(): void
    {
        // Spec §7.2 (7.16 R10, user decision): .XLSX is .xlsx.
        $path = self::temporary('XLSX');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame(Format::Xlsx, Reader::open($path)->format());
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

    public function testTheCompressionLevelIsThatOfTheCoreAnd5ByDefault(): void
    {
        // Spec §7.2 (#833, user decision): from 1 to 9, as in zlib.
        $file = static function (?int $level): string {
            $path = self::temporary('xlsx');
            $writer = $level === null ? Writer::create($path) : Writer::create($path, compression: $level);
            $sheet = $writer->addSheet('S');
            for ($i = 0; $i < 2000; $i++) {
                $sheet->addRow([$i * 1.25, 'order ' . $i * 7919 % 1000]);
            }
            $writer->close();

            return (string) file_get_contents($path);
        };
        $default = $file(null);

        self::assertTrue($default === $file(5));
        self::assertFalse($default === $file(6));
        self::assertGreaterThan(strlen($file(9)), strlen($file(1)));
    }

    /** @return iterable<string, array{string, int}> */
    public static function levelsThatAreNone(): iterable
    {
        yield '0' => ['xlsx', 0];
        yield '10' => ['ods', 10];
        yield 'negative' => ['xlsx', -1];
        yield '261, 5 in one byte' => ['ods', 261];
        yield 'in csv, which ignores a valid one' => ['csv', 10];
        yield 'in xls, which ignores a valid one' => ['xls', 0];
    }

    #[DataProvider('levelsThatAreNone')]
    public function testACompressionLevelOutside1To9IsAValueError(string $extension, int $level): void
    {
        // Spec §7.2: an invalid option, checked in every File Format as CsvOptions.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage("\$compression must be from 1 to 9, $level given");

        Writer::create(self::temporary($extension), compression: $level);
    }

    public function testACsvWithAPasswordIsAValueErrorAndLeavesTheFileAsItWas(): void
    {
        // #32: never a file in clear; §7.2: options in conflict.
        $path = self::temporary('csv');
        file_put_contents($path, 'before');

        try {
            Writer::create($path, password: 'secret');
            self::fail('no \ValueError');
        } catch (\ValueError $e) {
            self::assertSame('a csv cannot have a password', $e->getMessage());
        }

        self::assertSame('before', file_get_contents($path));
    }

    public function testAnXlsWithAPasswordIsAValueErrorThatSaysWhy(): void
    {
        // #32, user decision: why, and what to write instead.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage(
            'an xls cannot have a password: its encryption, RC4, is weak; write an xlsx instead',
        );

        Writer::create(self::temporary('xls'), password: 'secret');
    }

    /** @return iterable<string, array{string}> */
    public static function encryptedExtensions(): iterable
    {
        yield 'xlsx' => ['xlsx'];
        yield 'ods' => ['ods'];
    }

    #[DataProvider('encryptedExtensions')]
    public function testAWorkbookWithAPasswordOpensOnlyWithIt(string $extension): void
    {
        // #32, spec §9.5.
        $path = self::temporary($extension);
        $writer = Writer::create($path, password: 'pàss€1');
        $writer->addSheet('S')->addRow(['secret', 1.5]);
        $writer->close();

        $reader = Reader::open($path, password: 'pàss€1');
        self::assertSame([1 => ['secret', 1.5]], iterator_to_array($reader->firstSheet()->rows()));
        $this->expectException(WrongPassword::class);

        Reader::open($path, password: 'wrong');
    }

    public function testAnEmptyPasswordIsAValueError(): void
    {
        // #32, user decision: a form left blank never gives a file in clear.
        $path = self::temporary('xlsx');

        try {
            Writer::create($path, password: '');
            self::fail('no \ValueError');
        } catch (\ValueError $e) {
            self::assertSame('the password is empty', $e->getMessage());
        }
    }

    public function testAPasswordOver255CharactersIsALimit(): void
    {
        // #32, user decision: Excel refuses it too.
        $this->expectException(LimitExceeded::class);
        $this->expectExceptionMessage('the password is longer than 255 UTF-16 code units');

        Writer::create(self::temporary('xlsx'), password: str_repeat('a', 256));
    }

    public function testThePasswordNeverShowsInATrace(): void
    {
        // #32: `#[\SensitiveParameter]` of `create()` and of `open()`.
        $output = self::php(<<<'PHP'
            foreach ([
                fn() => CellStream\Writer::create('php://output', CellStream\Format::Csv, password: 'secret'),
                fn() => CellStream\Reader::open('missing.xlsx', password: 'secret'),
            ] as $call) {
                try {
                    $call();
                } catch (\Throwable $e) {
                    $arguments = $e->getTrace()[0]['args'];
                    echo get_class($e), ' ', get_class(end($arguments)), "\n", $e, "\n";
                }
            }
            PHP, ['zend.exception_ignore_args=0', 'zend.exception_string_param_max_len=100']);

        self::assertStringContainsString('ValueError SensitiveParameterValue', $output);
        self::assertStringContainsString('CellStream\IoFailure SensitiveParameterValue', $output);
        self::assertStringNotContainsString('secret', $output);
    }

    /** @return iterable<string, array{string, ?string, ?float, float}> */
    public static function normalFonts(): iterable
    {
        // The pixels of 15.5 characters are 114 with digits of 7 px and 129
        // with 8 px (spec §5.4); they read back as characters.
        yield 'none, Calibri 11' => ['xlsx', null, null, 109 / 7];
        yield 'both' => ['xlsx', 'Verdana', 10.0, 15.5];
        yield 'both in xls' => ['xls', 'Verdana', 10.0, 15.5];
        yield 'both in ods' => ['ods', 'Verdana', 10.0, 15.5];
        yield 'only the size, Calibri 12' => ['xlsx', null, 12.0, 15.5];
        yield 'only the size, Arial 11' => ['xls', null, 11.0, 15.5];
        yield 'only the name, Verdana 10' => ['ods', 'Verdana', null, 15.5];
        yield 'only the name, Verdana 11' => ['xlsx', 'Verdana', null, 109 / 7];
    }

    #[DataProvider('normalFonts')]
    public function testTheNormalFontDecidesTheWidths(string $extension, ?string $name, ?float $size, float $width): void
    {
        // Spec §5.4, §7.2 (#39, user decision): what is missing is the
        // default of the File Format.
        $path = self::temporary($extension);
        $writer = Writer::create($path, normalFont: $name, normalFontSize: $size);
        $style = new Style(font: new Font(name: $name, size: $size, bold: true));
        $writer->addSheet('S', [0 => 15.5])->addRow([new Cell('x', style: $style)]);
        $writer->close();

        $sheet = Reader::open($path)->sheet('S');
        self::assertSame($width, $sheet->columnWidths()[0]);
        $font = iterator_to_array($sheet->cells())[1][0]?->style?->font;
        self::assertTrue($font?->bold);
        self::assertNull($font->name);
        self::assertNull($font->size);
    }

    /** @return iterable<string, array{string, ?string, ?float, class-string<\Throwable>, string}> */
    public static function normalFontsThatAreRejected(): iterable
    {
        yield 'an empty name' => ['xlsx', '', null, InvalidValue::class, 'font name is empty'];
        yield 'not UTF-8' => ['ods', "\xFF", null, InvalidValue::class, '$normalFont is not UTF-8'];
        yield 'a long name' => [
            'xls',
            str_repeat('n', 32),
            null,
            LimitExceeded::class,
            'font name "' . str_repeat('n', 32) . '" is longer than the 31 characters of xls',
        ];
        yield 'a size of 0' => [
            'ods',
            null,
            0.0,
            InvalidValue::class,
            'font size 0 is not a finite number of points greater than 0',
        ];
        yield 'a large size' => [
            'xlsx',
            null,
            410.0,
            LimitExceeded::class,
            'font size 410 is outside the 1 to 409 points of xlsx',
        ];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('normalFontsThatAreRejected')]
    public function testANormalFontIsRejectedAsTheOneOfAStyle(string $extension, ?string $name, ?float $size, string $class, string $message): void
    {
        $this->expectException($class);
        $this->expectExceptionMessage($message);

        Writer::create(self::temporary($extension), normalFont: $name, normalFontSize: $size);
    }

    public function testACsvIgnoresTheNormalFont(): void
    {
        $path = self::temporary('csv');
        $writer = Writer::create($path, normalFont: "\xFF", normalFontSize: -1.0);
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame("x\r\n", file_get_contents($path));
    }

    public function testAStringThatIsNotUtf8IsAnInvalidValue(): void
    {
        // Spec §7.1 (7.13a, user decision): the Core takes only UTF-8.
        $writer = $this->writer = Writer::create(self::temporary('xlsx'));
        try {
            $writer->addSheet("\xff");
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame('the name of a Sheet is not UTF-8', $e->getMessage());
        }
        $sheet = $writer->addSheet('Dati');
        try {
            // Spec §8.3 (#834, user decision): the Sheet and the Cell too.
            $sheet->addRow([2 => "caf\xe9"], at: 5);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame("a string is not UTF-8 (sheet 'Dati', cell C5)", $e->getMessage());
            self::assertSame(['Dati', 5, 3], [$e->getSheet(), $e->getRow(), $e->getColumn()]);
        }
        $sheet->addRow(['x'], at: 5);
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage("a string is not UTF-8 (sheet 'Dati', cell B6)");
        $sheet->addRow(['x', "\xff"]);
    }

    public function testARowStyleThatIsNotUtf8IsAnInvalidValueWithItsRow(): void
    {
        // Spec §8.3: only what is known, so no column.
        $this->writer = Writer::create(self::temporary('xlsx'));
        $sheet = $this->writer->addSheet('S');
        try {
            $sheet->addRow(['x'], new Style(fill: "\xff"), at: 3);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame("Style::\$fill is not UTF-8 (sheet 'S', row 3)", $e->getMessage());
            self::assertSame(['S', 3, null], [$e->getSheet(), $e->getRow(), $e->getColumn()]);
        }
    }

    /** @return iterable<string, array{string, string, class-string<\Throwable>}> */
    public static function sheetNamesThatAreRejected(): iterable
    {
        yield 'empty' => ['xlsx', '', InvalidValue::class];
        yield 'empty in ods' => ['ods', '', InvalidValue::class];
        yield 'a character Excel refuses' => ['xls', '2026/01', InvalidValue::class];
        yield 'an apostrophe at the start' => ['xlsx', "'Dati", InvalidValue::class];
        yield 'already used' => ['ods', 'FIRST', InvalidValue::class];
        yield 'too long' => ['xlsx', str_repeat('x', 32), LimitExceeded::class];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('sheetNamesThatAreRejected')]
    public function testOnlyTheLengthOfASheetNameIsALimit(string $extension, string $name, string $class): void
    {
        // Spec §9.2, §9.3 (#834, user decision).
        $this->writer = Writer::create(self::temporary($extension));
        $this->writer->addSheet('First');

        $this->expectException($class);
        $this->writer->addSheet($name);
    }

    /** @return iterable<string, array{mixed, string}> */
    public static function valueObjectsNotUtf8(): iterable
    {
        yield 'the code of an ErrorValue' => [new ErrorValue("#N/A\xff"), 'ErrorValue::$code is not UTF-8'];
        yield 'the formula of a Cell' => [new Cell(1, "=A1&\"\xff\""), 'Cell::$formula is not UTF-8'];
        yield 'the number format of a Style' => [new Cell(1, style: new Style(numberFormat: "0\xff")), 'Style::$numberFormat is not UTF-8'];
        yield 'the fill of a Style' => [new Cell(1, style: new Style(fill: "#FF000\xff")), 'Style::$fill is not UTF-8'];
        yield 'the name of a Font' => [new Cell(1, style: new Style(font: new Font(name: "Arial\xff"))), 'Font::$name is not UTF-8'];
        yield 'the colour of a Font' => [new Cell(1, style: new Style(font: new Font(color: "\xff"))), 'Font::$color is not UTF-8'];
        yield 'a string of a RichText' => [new RichText(['a', "\xff"]), 'a string of RichText::$runs is not UTF-8'];
        yield 'the text of a TextRun' => [new Cell(new RichText([new TextRun("\xff")])), 'TextRun::$text is not UTF-8'];
        yield 'the name of the Font of a TextRun' => [
            new RichText([new TextRun('a', new Font(name: "\xff"))]),
            'Font::$name is not UTF-8',
        ];
        yield 'the colour of a Border' => [
            new Cell(1, style: new Style(borders: Borders::all(BorderStyle::Thin, "\xff"))),
            'Border::$color is not UTF-8',
        ];
    }

    #[DataProvider('valueObjectsNotUtf8')]
    public function testAValueObjectWithAStringThatIsNotUtf8IsAnInvalidValueWhenAddRowUsesIt(mixed $value, string $message): void
    {
        // Spec §7.1 (7.16 R9, user decision): the object keeps the bytes.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        try {
            $sheet->addRow([$value]);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame("{$message} (sheet 'S', cell A1)", $e->getMessage());
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame([1 => ['next']], iterator_to_array(Reader::open($path)->firstSheet()->rows()));
    }

    /** @return iterable<string, array{int|float, string}> */
    public static function numbersWithoutANumber(): iterable
    {
        yield '2^53 + 1' => [2 ** 53 + 1, "the int 9007199254740993 is beyond ±2^53 (sheet 'S', cell A1)"];
        yield '-2^53 - 1' => [-(2 ** 53) - 1, 'the int -9007199254740993 is beyond ±2^53'];
        yield 'NAN' => [NAN, 'NaN'];
        yield 'INF' => [INF, 'inf'];
    }

    #[DataProvider('numbersWithoutANumber')]
    public function testANumberTheFormatsCannotHoldIsAnInvalidValue(int|float $number, string $message): void
    {
        // Spec §7.1: InvalidValue for an int beyond ±2^53, NAN, INF.
        $sheet = $this->sheet();
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage($message);
        $sheet->addRow([$number]);
    }

    public function testAnIntAt2To53IsWrittenExactly(): void
    {
        // Spec §7.1: ±2^53 is the edge of the ints an f64 holds exactly.
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([2 ** 53, -(2 ** 53)]);
        $writer->close();

        self::assertSame("9007199254740992,-9007199254740992\r\n", file_get_contents($path));
    }

    public function testAnErrorValueComesBackFromTheReader(): void
    {
        // Spec §7.1: ErrorValue both ways.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([new ErrorValue('#DIV/0!')]);
        $writer->close();

        $value = iterator_to_array(Reader::open($path)->sheet('S')->rows())[1][0];

        self::assertInstanceOf(ErrorValue::class, $value);
        self::assertSame('#DIV/0!', $value->code);
    }

    public function testADateIsWrittenAsADateTimeAtItsWallTime(): void
    {
        // Spec §7.1: any DateTimeInterface, the wall time with its zone
        // ignored, always a DateTime, never a Date.
        $tokyo = new \DateTimeZone('Asia/Tokyo');
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new \DateTimeImmutable('2024-03-10 14:30:15.25', $tokyo),
            new \DateTime('2024-03-10 00:00', $tokyo),
        ]);
        $writer->close();

        self::assertSame("2024-03-10 14:30:15.25,2024-03-10 00:00:00\r\n", file_get_contents($path));
    }

    public function testTheWallTimeIsTheStateOfTheDateNotItsFormat(): void
    {
        // Spec §7.1 (#523 8.11 R8, user decision): the wall time is read
        // from the object, after modify, setTimestamp and setTimezone too,
        // and a subclass that overrides format() does not change it.
        $date = new \DateTime('2024-03-10 23:30:00.5', new \DateTimeZone('UTC'));
        $date->modify('+1 hour');
        $moved = (new \DateTimeImmutable('@1710000000'))->setTimezone(new \DateTimeZone('Asia/Tokyo'));
        $stamped = (new \DateTime('now', new \DateTimeZone('Europe/Rome')))->setTimestamp(1700000000);
        $lying = new class ('2024-03-10 14:30') extends \DateTimeImmutable {
            public function format(string $format): string
            {
                return '1999-01-01 00:00:00.000000';
            }
        };
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([$date, $moved, $stamped, $lying]);
        $writer->close();

        self::assertSame(
            "2024-03-11 00:30:00.5,2024-03-10 01:00:00,2023-11-14 23:13:20,2024-03-10 14:30:00\r\n",
            file_get_contents($path),
        );
    }

    public function testADateNotInitializedByItsConstructorIsTheErrorOfPhp(): void
    {
        $sheet = $this->sheet();
        $this->expectException(\DateObjectError::class);
        $sheet->addRow([(new \ReflectionClass(\DateTimeImmutable::class))->newInstanceWithoutConstructor()]);
    }

    /** @return iterable<string, array{int, string}> */
    public static function yearsWithoutADateTime(): iterable
    {
        yield '10000' => [10000, '10000-01-01'];
        yield '0' => [0, '0000-01-01'];
        yield '-1' => [-1, '-0001-01-01'];
    }

    #[DataProvider('yearsWithoutADateTime')]
    public function testADateOutsideTheYears1To9999IsAnInvalidValue(int $year, string $shown): void
    {
        // Spec §5.1: a DateTime covers the years 1 to 9999.
        $sheet = $this->sheet();
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage("the date $shown 00:00:00.000000 is outside the years 1 to 9999");
        $sheet->addRow([(new \DateTimeImmutable('2024-01-01'))->setDate($year, 1, 1)]);
    }

    public function testADateIntervalIsWrittenAsADuration(): void
    {
        // Spec §7.1 (7.13b, user decision): a day is 24 hours, the days of
        // diff() count the years and months; invert is the sign.
        $backwards = new \DateInterval('PT1M');
        $backwards->invert = 1;
        $backwards->f = 0.5;
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new \DateInterval('PT36H30M'),
            new \DateInterval('P1DT2S'),
            $backwards,
            (new \DateTimeImmutable('2024-01-01'))->diff(new \DateTimeImmutable('2024-02-10 01:00')),
        ]);
        $writer->close();

        self::assertSame("36:30:00,24:00:02,-0:01:00.5,961:00:00\r\n", file_get_contents($path));
    }

    /** @return iterable<string, array{string}> */
    public static function intervalsWithoutALength(): iterable
    {
        yield 'a month' => ['P1M'];
        yield 'a year' => ['P1Y'];
    }

    #[DataProvider('intervalsWithoutALength')]
    public function testADateIntervalWithYearsOrMonthsIsAnInvalidValue(string $interval): void
    {
        // Spec §7.1 (7.13b, user decision): a year or a month has no fixed
        // length, unless diff() counted the days.
        $sheet = $this->sheet();
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('a DateInterval with years or months and no days of diff() has no fixed length');
        $sheet->addRow([new \DateInterval($interval)]);
    }

    public function testADateIntervalBeyondAnI64OfMicrosecondsIsAnInvalidValue(): void
    {
        // Spec §5.1: a Duration is microseconds in an i64.
        $interval = new \DateInterval('PT0S');
        $interval->h = PHP_INT_MAX;
        $sheet = $this->sheet();
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('a DateInterval is beyond the microseconds of an i64');
        $sheet->addRow([$interval]);
    }

    #[DataProvider('workbookExtensions')]
    public function testDatesAndIntervalsComeBackFromTheReader(string $extension): void
    {
        // Spec §7.1: the wall time both ways, a Duration as hours.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new \DateTimeImmutable('2024-03-10 14:30:15', new \DateTimeZone('Asia/Tokyo')),
            new \DateInterval('P1DT12H30M'),
        ]);
        $writer->close();

        [$date, $interval] = iterator_to_array(Reader::open($path)->sheet('S')->rows())[1];

        self::assertInstanceOf(\DateTimeImmutable::class, $date);
        self::assertSame('2024-03-10 14:30:15', $date->format('Y-m-d H:i:s'));
        self::assertInstanceOf(\DateInterval::class, $interval);
        self::assertSame('36:30:00', $interval->format('%h:%I:%S'));
    }

    /** @return iterable<string, array{mixed}> */
    public static function valuesWithoutAMapping(): iterable
    {
        yield 'an array' => [[1]];
        yield 'an object' => [new \stdClass()];
        yield 'a Cell in a Cell' => [new Cell(new Cell(1))];
    }

    #[DataProvider('workbookExtensions')]
    public function testTheStyleOfARowGoesToItsCellsWithoutOne(string $extension): void
    {
        // Spec §5.3, §7.2: the Style of the row applies to the Cells without
        // their own; Cell(null, style: ...) writes an empty Cell with Style.
        $path = self::temporary($extension);
        $bold = new Style(font: new Font(bold: true), hAlign: HAlign::Center, numberFormat: '0.00');
        $filled = new Style(fill: '#ff0000', borders: Borders::all(BorderStyle::Thin, '#0000FF'));
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([1.5, new Cell(2.5, style: $filled), new Cell(null, style: $filled)], $bold);
        $writer->close();

        [$first, $second, $empty] = Reader::open($path)->firstSheet()->cells()->current();

        self::assertTrue($first?->style?->font?->bold);
        self::assertSame(HAlign::Center, $first->style->hAlign);
        self::assertSame('0.00', $first->style->numberFormat);
        self::assertSame('#FF0000', $second?->style?->fill);
        self::assertSame('#0000FF', $second->style->borders?->left?->color);
        self::assertSame(BorderStyle::Thin, $second->style->borders->top?->style);
        self::assertNull($second->style->font);
        self::assertNull($empty?->value);
        self::assertSame($second->style, $empty?->style);
    }

    #[DataProvider('workbookExtensions')]
    public function testTheIndentAndTheDiagonalReadBack(string $extension): void
    {
        // Spec §5.3 (11.3b).
        $path = self::temporary($extension);
        $diagonal = new Diagonal(DiagonalDirection::Both, new Border(BorderStyle::Thin, '#0f0'));
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow(['x'], new Style(borders: new Borders(diagonal: $diagonal), hAlign: HAlign::Left, indent: 3));
        $writer->close();

        $style = Reader::open($path)->firstSheet()->cells()->current()[0]?->style;

        self::assertSame(3, $style?->indent);
        $read = $style->borders?->diagonal;
        self::assertSame(
            [DiagonalDirection::Both, BorderStyle::Thin, '#00FF00'],
            [$read?->direction, $read?->border->style, $read?->border->color],
        );
    }

    #[DataProvider('workbookExtensions')]
    public function testSuperscriptAndSubscriptReadBack(string $extension): void
    {
        // Spec §5.3 (11.9a).
        $path = self::temporary($extension);
        $script = static fn(Script $script): Style => new Style(font: new Font(script: $script));
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new Cell('m2', style: $script(Script::Superscript)),
            new Cell(2, style: $script(Script::Subscript)),
            'x',
        ]);
        $writer->close();

        $cells = Reader::open($path)->firstSheet()->cells()->current();

        self::assertSame(
            [Script::Superscript, Script::Subscript, null],
            array_map(static fn(?Cell $cell): ?Script => $cell?->style?->font?->script, $cells),
        );
        unlink($path);
    }

    public function testAColourIs3Or6HexDigitsInAnyCaseWithAnOptionalHash(): void
    {
        // 7.14c, user decision.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new Cell(1, style: new Style(fill: '#abc')),
            new Cell(2, style: new Style(fill: 'ABCDEF')),
            new Cell(3, style: new Style(font: new Font(color: 'f00'))),
            new Cell(4, style: new Style(borders: Borders::all(BorderStyle::Thin, '#00Ff00'))),
        ]);
        $writer->close();

        [$short, $long, $font, $border] = Reader::open($path)->firstSheet()->cells()->current();

        self::assertSame('#AABBCC', $short?->style?->fill);
        self::assertSame('#ABCDEF', $long?->style?->fill);
        self::assertSame('#FF0000', $font?->style?->font?->color);
        self::assertSame('#00FF00', $border?->style?->borders?->top?->color);
    }

    /** @return iterable<string, array{Style, string}> */
    public static function badStyleValues(): iterable
    {
        yield 'a name' => [new Style(fill: 'red'), 'the colour "red" of Style::$fill is not 3 or 6 hex digits'];
        yield '4 digits' => [new Style(fill: '#FFFF'), 'the colour "#FFFF" of Style::$fill is not 3 or 6 hex digits'];
        yield 'a sign' => [new Style(font: new Font(color: '+ff')), 'the colour "+ff" of Font::$color is not 3 or 6 hex digits'];
        yield 'two hashes' => [
            new Style(borders: Borders::all(BorderStyle::Thin, '##fff')),
            'the colour "##fff" of Border::$color is not 3 or 6 hex digits',
        ];
        // Spec §5.3: up to 250 levels; past a u8 the Binding refuses.
        yield 'an indent past a u8' => [new Style(indent: 256), 'the indent 256 of Style::$indent is outside a u8, 0 to 255'];
        yield 'a negative indent' => [new Style(indent: -1), 'the indent -1 of Style::$indent is outside a u8, 0 to 255'];
        // Spec §7.2 (7.14c): the Binding checks only the i16 of the Core.
        yield 'a rotation past an i16' => [
            new Style(rotation: 40000),
            'the rotation 40000 of Style::$rotation is outside an i16, -32768 to 32767',
        ];
    }

    #[DataProvider('badStyleValues')]
    public function testABadColourOrRotationIsInvalidValueAndTheWriterGoesOn(Style $style, string $message): void
    {
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        try {
            $sheet->addRow([new Cell(1, style: $style)]);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame("{$message} (sheet 'S', cell A1)", $e->getMessage());
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame([1 => ['next']], iterator_to_array(Reader::open($path)->firstSheet()->rows()));
    }

    public function testWithStrictAStyleTheFormatCannotHoldIsInvalidValueEachTimeTheWriterSeesIt(): void
    {
        // Spec §5.3, §7.2 (Q9): the error comes each time the Binding sees
        // the object, even as the Style of a row without Cells; a Style that
        // failed is not kept. ods has no hair line (#352).
        $hair = new Style(borders: Borders::all(BorderStyle::Hair));
        $path = self::temporary('ods');
        $writer = Writer::create($path, styleFidelity: StyleFidelity::Strict);
        $sheet = $writer->addSheet('S');
        foreach ([[], [new Cell('x', style: $hair)]] as $values) {
            try {
                $sheet->addRow($values, $values === [] ? $hair : null);
                self::fail('no exception');
            } catch (InvalidValue $e) {
                self::assertStringContainsString('Hair', $e->getMessage());
            }
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame([1 => ['next']], iterator_to_array(Reader::open($path)->firstSheet()->rows()));
    }

    public function testTheWriterKeepsOnlyTheLastStyleObjectItSaw(): void
    {
        // Spec §7.2 (Q9): the cache does not grow with the rows; two equal
        // objects get the same Style from the Core's deduplication.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $first = new Style(fill: 'FF0000');
        $sheet->addRow([new Cell('a', style: $first)]);
        $kept = \WeakReference::create($first);
        unset($first);
        $sheet->addRow([new Cell('b', style: new Style(fill: 'FF0000'))]);

        self::assertNull($kept->get());

        $writer->close();
        $cells = iterator_to_array(Reader::open($path)->firstSheet()->cells());
        self::assertSame($cells[1][0]?->style, $cells[2][0]?->style);
        self::assertNotNull($cells[1][0]?->style?->fill);
    }

    public function testTheStylesOfARowAreAddedInColumnOrderWhateverTheOrderOfItsKeys(): void
    {
        // Spec §7.2 (Q9; #757 24.2): the order of the keys does not change
        // the bytes written, Styles included.
        $a = new Cell('a', style: new Style(fill: 'FF0000'));
        $b = new Cell('b', style: new Style(fill: '00FF00'));
        $files = [];
        foreach ([[0 => $a, 1 => $b], [1 => $b, 0 => $a]] as $values) {
            $path = self::temporary('xlsx');
            $writer = Writer::create($path);
            $writer->addSheet('S')->addRow($values);
            $writer->close();
            $files[] = file_get_contents($path);
        }

        self::assertSame($files[0], $files[1]);
    }

    public function testApproximateIsTheDefault(): void
    {
        // Spec §5.3, §7: a dash-dot line is a dashed one in ods.
        $path = self::temporary('ods');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow(['x'], new Style(borders: Borders::all(BorderStyle::DashDot)));
        $writer->close();

        $cell = Reader::open($path)->firstSheet()->cells()->current()[0];

        self::assertSame(BorderStyle::Dashed, $cell?->style?->borders?->top?->style);
    }

    #[DataProvider('workbookExtensions')]
    public function testMergedCellsComeBackFromTheReader(string $extension): void
    {
        // Spec §5.5, §7.2: A1 notation in any case, before the first row of
        // the range.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $sheet->mergeCells('A1:B2');
        $sheet->mergeCells('c3:d3');
        $sheet->addRow(['a']);
        $sheet->addRow([]);
        $sheet->addRow([2 => 'c']);
        $writer->close();

        $read = Reader::open($path)->firstSheet();
        iterator_to_array($read->rows());

        self::assertSame(['A1:B2', 'C3:D3'], $read->mergedRanges());
    }

    /** @return iterable<string, array{string, class-string<\Throwable>, string}> */
    public static function badRanges(): iterable
    {
        $notA1 = '"%s" is not a range in A1 notation, such as A1:C2';
        yield 'a dash' => ['A1-B2', \ValueError::class, sprintf($notA1, 'A1-B2')];
        yield 'a $' => ['$A$1:$B$2', \ValueError::class, sprintf($notA1, '$A$1:$B$2')];
        yield 'backwards' => ['C1:A1', \ValueError::class, 'the first Cell of "C1:A1" is after the last one'];
        yield 'past the API' => ['A1:CRXQ1', LimitExceeded::class, 'a column of "A1:CRXQ1" is past column 65,536, the last of the API'];
        yield 'one Cell' => ['B2', LimitExceeded::class, 'a merged range needs more than one cell'];
        yield 'past the grid' => ['A1:XFE1', LimitExceeded::class, 'the merged range is outside the grid of 1,048,576 rows by 16,384 columns'];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('badRanges')]
    public function testARangeThatIsNotA1IsAValueErrorAndTheWriterGoesOn(string $range, string $class, string $message): void
    {
        // Spec §5.5, §7.2 (Q6): neither poisons.
        $path = self::temporary('xlsx');
        $this->writer = Writer::create($path);
        $sheet = $this->writer->addSheet('S');
        try {
            $sheet->mergeCells($range);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertInstanceOf($class, $e);
            self::assertStringContainsString($message, $e->getMessage());
        }
        $sheet->mergeCells('A1:B1');
        $sheet->addRow(['next']);
        $this->writer->close();

        $read = Reader::open($path)->firstSheet();
        iterator_to_array($read->rows());
        self::assertSame(['A1:B1'], $read->mergedRanges());
    }

    #[DataProvider('workbookExtensions')]
    public function testACellWritesItsValueAndItsFormula(string $extension): void
    {
        // Spec §5.2, §7: the value of a Cell with a Formula is its Cached
        // Result.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([new Cell('plain'), new Cell(42, formula: '=6*7'), 'next']);
        $writer->close();

        [$plain, $formula, $next] = Reader::open($path)->firstSheet()->cells()->current();

        self::assertSame('plain', $plain?->value);
        self::assertFalse($plain->hasFormula);
        self::assertSame(42, $formula?->value);
        self::assertSame('=6*7', $formula->formula);
        self::assertSame('next', $next?->value);
    }

    /** @return iterable<string, array{string}> */
    public static function extensions(): iterable
    {
        yield 'csv' => ['csv'];
        yield from self::workbookExtensions();
    }

    #[DataProvider('extensions')]
    public function testARichTextReadsAsTheStringOfItsText(string $extension): void
    {
        // Spec §5.1 (#827 11.9b): alone, in a Cell, as a Cached Result and
        // written twice.
        $rich = new RichText(['Total ', new TextRun('due', new Font(bold: true, color: '#C00000'))]);
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $sheet->addRow([$rich, new Cell($rich), new Cell($rich, '=A1'), new RichText([]), 'end']);
        $sheet->addRow([$rich]);
        $writer->close();

        $format = $extension === 'csv' ? Format::Csv : null;
        $rows = iterator_to_array(Reader::open($path, format: $format)->firstSheet()->rows());
        self::assertSame([1 => ['Total due', 'Total due', 'Total due', null, 'end'], 2 => ['Total due']], $rows);
    }

    public function testTheRunsOfAnXlsxReadBackAndKeepWhenWrittenAgain(): void
    {
        // Spec §5.1 (#827 11.9c): each says what differs from the Cell.
        $style = new Style(font: new Font(bold: true, underline: Underline::Single, script: Script::Subscript));
        $rich = new RichText([
            'as the Cell',
            new TextRun('plain', new Font(bold: false, underline: Underline::None, script: Script::Baseline)),
            new TextRun('red', new Font(name: 'Arial', size: 9.5, bold: true, color: '#C00000')),
        ]);
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([new Cell($rich, style: $style), 'no runs']);
        $writer->close();

        $again = self::temporary('xlsx');
        $writer = Writer::create($again);
        $writer->addSheet('S')->addRow(Reader::open($path)->firstSheet()->cells()->current());
        $writer->close();

        foreach ([$path, $again] as $file) {
            [$cell, $plain] = Reader::open($file)->firstSheet()->cells()->current();
            self::assertSame('as the Cellplainred', $cell?->value);
            self::assertNull($plain?->richText);
            self::assertEquals([
                new TextRun('as the Cell'),
                new TextRun('plain', new Font(bold: false, underline: Underline::None, script: Script::Baseline)),
                new TextRun('red', new Font(name: 'Arial', size: 9.5, color: '#C00000')),
            ], $cell->richText?->runs);
        }
    }

    public function testARunThatIsNoStringNorTextRunIsATypeErrorAndTheWriterGoesOn(): void
    {
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        foreach ([1, null, ['a'], new Font()] as $run) {
            try {
                // @phpstan-ignore argument.type
                $sheet->addRow([new RichText(['a', $run])]);
                self::fail('no exception');
            } catch (\TypeError $e) {
                self::assertSame('a run of RichText::$runs is not a string or a TextRun', $e->getMessage());
            }
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame("next\r\n", file_get_contents($path));
    }

    #[DataProvider('workbookExtensions')]
    public function testACellTakesTheKindAndTheRangeOfAnArrayFormula(string $extension): void
    {
        // Spec §5.2 (#176).
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([
            new Cell(6, '=SUM(A2:A4)', arrayKind: ArrayKind::Classic),
            new Cell(6, '=SUM(A2:A4)', arrayKind: ArrayKind::Dynamic, arrayRange: 'b1:C3'),
        ]);
        $writer->close();

        [$alone, $ranged] = Reader::open($path)->firstSheet()->cells()->current();

        // Only xlsx has dynamic arrays.
        $dynamic = $extension === 'xlsx' ? ArrayKind::Dynamic : ArrayKind::Classic;
        self::assertSame([ArrayKind::Classic, 'A1:A1'], [$alone?->arrayKind, $alone?->arrayRange]);
        self::assertSame([$dynamic, 'B1:C3'], [$ranged?->arrayKind, $ranged?->arrayRange]);
    }

    #[DataProvider('workbookExtensions')]
    public function testAnArrayFormulaThatCannotBeTranslatedIsCopiedAsItsValue(string $extension): void
    {
        // Spec §5.2 (#176): no error for the kind without the Formula. The
        // Formula has the prefix of another syntax.
        $source = self::ods(['content.xml' => '<office:document-content '
            . 'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet>'
            . '<table:table table:name="S"><table:table-row><table:table-cell table:formula="msoxl:=A1" '
            . 'table:number-matrix-rows-spanned="2" office:value-type="float" office:value="14"/>'
            . '</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>']);
        [$cell] = Reader::open($source)->firstSheet()->cells()->current();
        self::assertSame([null, true, ArrayKind::Classic, 'A1:A2'], [$cell?->formula, $cell?->hasFormula, $cell?->arrayKind, $cell?->arrayRange]);

        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S')->addRow([$cell]);
        $writer->close();

        [$copy] = Reader::open($path)->firstSheet()->cells()->current();
        self::assertSame([14, false, null], [$copy?->value, $copy?->hasFormula, $copy?->arrayKind]);
    }

    /** @return iterable<string, array{Cell, class-string<\Throwable>, string}> */
    public static function badArrays(): iterable
    {
        $of = static fn(?string $range, ?ArrayKind $kind = ArrayKind::Dynamic, ?string $formula = '=A1:A3')
            => new Cell(1, $formula, arrayKind: $kind, arrayRange: $range);
        $notA1 = '"%s" is not a range in A1 notation, such as A1:C2';
        yield 'a kind without a Formula' => [$of(null, formula: null), InvalidUsage::class, 'an array kind needs a Formula'];
        yield 'a range without a kind' => [$of('A1:A3', null), InvalidUsage::class, 'an array range needs an array kind'];
        yield 'a range alone' => [$of('A1:A3', null, null), InvalidUsage::class, 'an array range needs an array kind'];
        yield 'another first Cell' => [$of('A2:A3'), InvalidValue::class, 'the array range A2:A3 does not start at the Cell of its Formula'];
        yield 'not A1' => [$of('A1-A3'), \ValueError::class, sprintf($notA1, 'A1-A3')];
        yield 'not UTF-8' => [$of("\xff"), \ValueError::class, sprintf($notA1, "\u{FFFD}")];
        yield 'past the API' => [$of('A1:CRXQ1'), LimitExceeded::class, 'a column of "A1:CRXQ1" is past column 65,536, the last of the API'];
        yield 'past the grid' => [$of('A1:XFE1'), LimitExceeded::class, 'the array range A1:XFE1 is outside the grid of 1,048,576 rows by 16,384 columns'];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('badArrays')]
    public function testABadArrayFormulaIsRefusedAndTheWriterGoesOn(Cell $cell, string $class, string $message): void
    {
        // Spec §5.2, §7.2 (10.7b, user decisions).
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        try {
            $sheet->addRow([$cell]);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertInstanceOf($class, $e);
            self::assertStringContainsString($message, $e->getMessage());
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame([1 => ['next']], iterator_to_array(Reader::open($path)->firstSheet()->rows()));
    }

    #[DataProvider('valuesWithoutAMapping')]
    public function testAValueSection71DoesNotMapIsATypeError(mixed $value): void
    {
        // Spec §7.2 (Q6): \TypeError for a value that §7.1 does not map.
        $sheet = $this->sheet();
        $this->expectException(\TypeError::class);
        $this->expectExceptionMessage('a value of $values has a type §7.1 does not map');
        $sheet->addRow([$value]);
    }

    #[DataProvider('workbookExtensions')]
    public function testTheColumnWidthsOfAddSheetComeBackFromTheReader(string $extension): void
    {
        // Spec §5.4, §7.2: in characters, keyed by 0-based column in any
        // order, an int as a float; 0 hides the column. 8 characters are
        // 61 px, read back as 8.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S', [2 => 8, 0 => 0.0])->addRow(['x']);
        $writer->close();

        self::assertSame([0.0, null, 8.0], Reader::open($path)->firstSheet()->columnWidths());
    }

    #[DataProvider('workbookExtensions')]
    public function testTheDefaultColumnWidthOfAddSheetComesBackFromTheReader(string $extension): void
    {
        // Spec §5.4: null and 8.43 are the width of Excel, an int as a float.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('S', [0 => 20.0], 10)->addRow(['x']);
        $writer->addSheet('T', defaultColumnWidth: 8.43)->addRow(['x']);
        $writer->addSheet('U', [0 => 20.0], null)->addRow(['x']);
        $writer->close();

        $reader = Reader::open($path);
        $sheet = $reader->sheet('S');
        self::assertSame(10.0, $sheet->defaultColumnWidth());
        self::assertSame(20.0, $sheet->columnWidths()[0]);
        self::assertNull($reader->sheet('T')->defaultColumnWidth());
        self::assertNull($reader->sheet('U')->defaultColumnWidth());
    }

    #[DataProvider('workbookExtensions')]
    public function testTheVisibilityOfAddSheetComesBackFromTheReader(string $extension): void
    {
        // Spec §9.0, §9.3 (#827 11.7a): ods has no very hidden Sheet.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('A', visibility: SheetVisibility::Hidden)->addRow(['x']);
        $writer->addSheet('B', null, null, SheetVisibility::VeryHidden)->addRow(['x']);
        $writer->addSheet('C')->addRow(['x']);
        $writer->close();

        $reader = Reader::open($path);
        self::assertSame(SheetVisibility::Hidden, $reader->sheet('A')->visibility);
        $very = $extension === 'ods' ? SheetVisibility::Hidden : SheetVisibility::VeryHidden;
        self::assertSame($very, $reader->sheet('B')->visibility);
        self::assertSame(SheetVisibility::Visible, $reader->sheet('C')->visibility);
    }

    #[DataProvider('workbookExtensions')]
    public function testAWorkbookWithoutAVisibleSheetIsAnInvalidUsage(string $extension): void
    {
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('A', visibility: SheetVisibility::Hidden)->addRow(['x']);

        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('at least one Sheet must be visible');
        $writer->close();
    }

    #[DataProvider('workbookExtensions')]
    public function testTheActiveSheetOfAddSheetComesBackFromTheReader(string $extension): void
    {
        // Spec §9.0 (#827 11.12a, user decision).
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('A')->addRow(['x']);
        $writer->addSheet('B', active: true)->addRow(['x']);
        foreach (
            [
                'another Sheet is already the active one' => SheetVisibility::Visible,
                'the active Sheet must be visible' => SheetVisibility::Hidden,
            ] as $message => $visibility
        ) {
            try {
                $writer->addSheet('C', visibility: $visibility, active: true);
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame($message, $e->getMessage());
            }
        }
        $writer->addSheet('C')->addRow(['x']);
        $writer->close();

        self::assertSame('B', Reader::open($path)->activeSheet()->name);
    }

    #[DataProvider('workbookExtensions')]
    public function testTheFrozenRowsAndColumnsOfAddSheetComeBackFromTheReader(string $extension): void
    {
        // Spec §6 (#827 11.12b, user decision).
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $writer->addSheet('A', frozenRows: 1)->addRow(['x']);
        foreach (['frozenRows', 'frozenColumns'] as $argument) {
            try {
                $writer->addSheet('B', ...[$argument => -1]);
                self::fail('no exception');
            } catch (\ValueError $e) {
                self::assertSame("\$$argument is negative", $e->getMessage());
            }
            try {
                $writer->addSheet('B', ...[$argument => PHP_INT_MAX]);
                self::fail('no exception');
            } catch (LimitExceeded) {
            }
        }
        $writer->addSheet('B', frozenRows: 2, frozenColumns: 3)->addRow(['x']);
        $writer->close();

        $reader = Reader::open($path);
        $frozen = [];
        foreach ($reader->sheets() as $sheet) {
            iterator_to_array($sheet->rows());
            $frozen[$sheet->name] = [$sheet->frozenRows(), $sheet->frozenColumns()];
        }
        self::assertSame(['A' => [1, 0], 'B' => [2, 3]], $frozen);
    }

    #[DataProvider('workbookExtensions')]
    public function testThePageOrientationOfAddSheetComesBackFromTheReader(string $extension): void
    {
        // Spec §6 (#827 11.12d, user decision).
        $path = self::temporary($extension);
        $written = ['A' => PageOrientation::Landscape, 'B' => null, 'C' => PageOrientation::Portrait];
        $writer = Writer::create($path);
        foreach ($written as $name => $orientation) {
            $writer->addSheet($name, pageOrientation: $orientation)->addRow(['x']);
        }
        $writer->addSheet('D')->addRow(['x']);
        $writer->close();

        $read = [];
        foreach (Reader::open($path)->sheets() as $sheet) {
            iterator_to_array($sheet->rows());
            $read[$sheet->name] = $sheet->pageOrientation();
        }
        self::assertSame([...$written, 'D' => null], $read);
    }

    public function testARejectedDefaultColumnWidthLeavesTheWriterUsable(): void
    {
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        try {
            $writer->addSheet('S', defaultColumnWidth: 256.0);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame('default column width 256 is not a number of characters from 0 to 255', $e->getMessage());
        }
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame([1 => ['x']], iterator_to_array(Reader::open($path)->sheet('S')->rows()));
    }

    /** @return iterable<string, array{array<mixed>, class-string<\Throwable>, string}> */
    public static function widthsThatAreRejected(): iterable
    {
        yield 'a string key' => [['a' => 1.0], \TypeError::class, 'the key "a" of $columnWidths is not an int'];
        yield 'a negative key' => [[-1 => 1.0], \ValueError::class, 'the key -1 of $columnWidths is negative'];
        yield 'a key past the API' => [
            [65536 => 1.0],
            LimitExceeded::class,
            'the key 65536 of $columnWidths is past column 65,536, the last of the API',
        ];
        yield 'a key past the grid' => [
            [16384 => 1.0],
            LimitExceeded::class,
            'column beyond the grid of 1,048,576 rows by 16,384 columns (column XFE)',
        ];
        yield 'a string width' => [
            [1 => '8'],
            \TypeError::class,
            'the value of the key 1 of $columnWidths is not an int or a float',
        ];
        yield 'a width past 255' => [
            [1 => 256],
            InvalidValue::class,
            'column width 256 is not a number of characters from 0 to 255 (column B)',
        ];
    }

    /**
     * @param array<mixed> $widths
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('widthsThatAreRejected')]
    public function testARejectedColumnWidthLeavesTheWriterUsable(array $widths, string $class, string $message): void
    {
        // Spec §5.4, §7.2 (Q6): none of them poisons; no Sheet starts.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        try {
            // @phpstan-ignore argument.type
            $writer->addSheet('S', $widths);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertSame([$class, $message], [$e::class, $e->getMessage()]);
        }
        $writer->addSheet('S')->addRow(['x']);
        $writer->close();

        self::assertSame([1 => ['x']], iterator_to_array(Reader::open($path)->sheet('S')->rows()));
    }

    public function testAtWritesTheRowNumberedFrom1(): void
    {
        // Spec §7.2: at: is the row number from 1; without it, the row after
        // the last one written; the rows skipped are empty records (§9.4).
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $sheet->addRow(['a'], at: 3);
        $sheet->addRow(['b']);
        $sheet->addRow(['c'], at: 6);
        $writer->close();

        self::assertSame("\r\n\r\na\r\nb\r\n\r\nc\r\n", file_get_contents($path));
    }

    /** @return iterable<string, array{string, int, class-string<\Throwable>, string}> */
    public static function rowsThatAreRejected(): iterable
    {
        yield 'not after the last' => [
            'csv',
            2,
            InvalidUsage::class,
            "rows must be written in increasing order (sheet 'S', row 2)",
        ];
        yield 'row 0' => ['csv', 0, \ValueError::class, 'at: 0 is not a row number from 1'];
        yield 'past the API' => [
            'csv',
            (1 << 32) + 1,
            LimitExceeded::class,
            'at: 4294967297 is past row 4,294,967,296, the last of the API',
        ];
        yield 'past the grid' => [
            'xls',
            65537,
            LimitExceeded::class,
            "row beyond the 65,536 rows of xls (sheet 'S', row 65537)",
        ];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('rowsThatAreRejected')]
    public function testARejectedAtLeavesTheWriterUsable(string $extension, int $at, string $class, string $message): void
    {
        // Spec §7.2 (Q6, 7.13c user decisions): InvalidUsage for at: not
        // strictly increasing, \ValueError below 1, LimitExceeded past the
        // grid; none of them poisons, and the next row follows the last one.
        $path = self::temporary($extension);
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $sheet->addRow(['first'], at: 2);
        try {
            $sheet->addRow(['x'], at: $at);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertSame([$class, $message], [$e::class, $e->getMessage()]);
        }
        $sheet->addRow(['next']);
        $writer->close();

        $rows = Reader::open($path, format: Format::from($extension))->firstSheet()->rows();
        self::assertSame([2 => ['first'], 3 => ['next']], iterator_to_array($rows));
    }

    #[Group('test-hooks')]
    public function testWithoutAtTheRowAfterTheLastOfTheApiIsLimitExceeded(): void
    {
        // Spec §7.2 (7.16, user decision): the hook stands for
        // addRow(['a'], at: 4294967296), whose empty csv records are 8.6 GB.
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        row_written($writer, 1 << 32);
        try {
            $sheet->addRow(['b']);
            self::fail('no exception');
        } catch (LimitExceeded $e) {
            self::assertSame('the row after 4,294,967,296 is past the last of the API', $e->getMessage());
        }
        $writer->close();

        self::assertSame('', file_get_contents($path));
    }

    /** @return iterable<string, array{array<mixed>, class-string<\Throwable>, string}> */
    public static function keysThatAreNoColumn(): iterable
    {
        yield 'a string' => [['a' => 1], \TypeError::class, 'the key "a" of $values is not an int'];
        yield 'a negative int' => [[-1 => 1], \ValueError::class, 'the key -1 of $values is negative'];
        yield 'past the API' => [
            [65536 => 1],
            LimitExceeded::class,
            'the key 65536 of $values is past column 65,536, the last of the API',
        ];
    }

    /**
     * @param array<mixed> $values
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('keysThatAreNoColumn')]
    public function testAKeyOfValuesThatIsNoColumnLeavesTheWriterUsable(array $values, string $class, string $message): void
    {
        // Spec §7.2 (Q6): \TypeError, \ValueError and LimitExceeded, none
        // of them poisoning; the row is not written.
        $path = self::temporary('csv');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        try {
            // @phpstan-ignore argument.type
            $sheet->addRow($values);
            self::fail('no exception');
        } catch (\Throwable $e) {
            self::assertSame([$class, $message], [$e::class, $e->getMessage()]);
        }
        $sheet->addRow(['next']);
        $writer->close();

        self::assertSame("next\r\n", file_get_contents($path));
    }

    public function testAWriterComesOnlyFromCreate(): void
    {
        // Spec §7.2 (7.10): new throws the \Exception of ext-php-rs.
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');
        new Writer();
    }

    public function testAfterCloseASecondCloseDoesNothingAndEveryOtherMethodIsAnInvalidUsage(): void
    {
        // Spec §7.2 (Q8): even with arguments that would be rejected.
        $writer = Writer::create(self::temporary('csv'));
        $sheet = $writer->addSheet('S');
        $writer->close();
        $writer->close();

        foreach (self::callsOnASheet($writer, $sheet) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the Writer is closed', $e->getMessage());
            }
        }
    }

    /**
     * Every method of the Writer and of its Sheet, with valid arguments and
     * with arguments rejected before the Core sees them.
     *
     * @return list<\Closure(): mixed>
     */
    private static function callsOnASheet(Writer $writer, SheetWriter $sheet): array
    {
        return [
            static fn() => $writer->addSheet('T'),
            static fn() => $writer->addSheet("\xff"),
            static fn() => $writer->addSheet('T', columnWidths: [70000 => 1.0]),
            static fn() => $sheet->addRow(['x']),
            static fn() => $sheet->addRow(["\xff"]),
            static fn() => $sheet->addRow([70000 => 1]),
            static fn() => $sheet->addRow(['x'], at: 0),
            static fn() => $sheet->mergeCells('A1:B1'),
            static fn() => $sheet->mergeCells('not A1'),
        ];
    }

    public function testTheSheetWriterOfASheetThatAddSheetClosedIsAnInvalidUsage(): void
    {
        // Spec §7.2: addSheet closes the previous Sheet.
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $first = $writer->addSheet('A');
        $second = $writer->addSheet('B');

        foreach ([static fn() => $first->addRow(['a1']), static fn() => $first->mergeCells('A1:B1')] as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the Sheet is closed: addSheet started another', $e->getMessage());
            }
        }
        $second->addRow(['b1']);
        $writer->close();

        $reader = Reader::open($path);
        self::assertSame([], iterator_to_array($reader->sheet('A')->rows()));
        self::assertSame([1 => ['b1']], iterator_to_array($reader->sheet('B')->rows()));
    }

    public function testACloseThatFailsPoisonsTheWriterAndLeavesNoTemporaryFile(): void
    {
        // Spec §7.2, §8.2, §10.4: a directory took the path, so the rename fails.
        $dir = self::emptyDirectory();
        $path = "$dir/a.xlsx";
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('S');
        $sheet->addRow(['x']);
        mkdir($path);

        try {
            $writer->close();
            self::fail('no exception');
        } catch (IoFailure $failure) {
        }
        self::assertSame(['a.xlsx'], array_values(array_diff((array) scandir($dir), ['.', '..'])));
        $writer->close();
        // Spec §8.5: even with arguments that would be rejected.
        foreach (self::callsOnASheet($writer, $sheet) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the object is unusable after an earlier error', $e->getMessage());
                self::assertInstanceOf(IoFailure::class, $e->getPrevious());
                self::assertSame($failure->getMessage(), $e->getPrevious()->getMessage());
            }
        }
        rmdir($path);
        rmdir($dir);
    }

    #[Group('test-hooks')]
    public function testAPanicOnAnOpenWriterPoisonsItAndDiscardsItsFile(): void
    {
        // Spec §7.3 (Q12), §8.2: the Writer behaves as one destroyed without
        // close(), without the warning (failOnWarning) of a destroyed one.
        $dir = self::emptyDirectory();
        $writer = Writer::create("$dir/a.xlsx");
        $sheet = $writer->addSheet('S');
        $sheet->addRow(['x']);

        try {
            panic_in($writer);
            self::fail('no panic');
        } catch (\Error $panic) {
            self::assertSame(\Error::class, $panic::class);
            self::assertStringStartsWith('Rust panic: ', $panic->getMessage());
        }
        self::assertSame([], array_values(array_diff((array) scandir($dir), ['.', '..'])));
        $writer->close();
        foreach (self::callsOnASheet($writer, $sheet) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the object is unusable after an earlier error', $e->getMessage());
                $previous = $e->getPrevious();
                self::assertInstanceOf(\Error::class, $previous);
                self::assertSame([\Error::class, $panic->getMessage()], [$previous::class, $previous->getMessage()]);
            }
        }
        unset($writer, $sheet);
        rmdir($dir);
    }

    public function testAWriterDestroyedWithoutCloseDiscardsItsFileWithAWarning(): void
    {
        // Spec §7.2 (Q17): __destruct runs even with exit(); a closed Writer is silent.
        $dir = self::emptyDirectory();

        $output = self::php(<<<PHP
            \$closed = CellStream\\Writer::create('$dir/closed.csv');
            \$closed->addSheet('S')->addRow(['x']);
            \$closed->close();
            \$open = CellStream\\Writer::create('$dir/open.csv');
            \$open->addSheet('S')->addRow(['x']);
            exit();
            PHP);

        self::assertSame(1, substr_count($output, 'Warning'), $output);
        self::assertStringContainsString(
            'CellStream\Writer::__destruct(): the Writer was destroyed without close(): its file is discarded',
            $output,
        );
        self::assertSame(['closed.csv'], array_values(array_diff((array) scandir($dir), ['.', '..'])));
        unlink("$dir/closed.csv");
        rmdir($dir);
    }

    /** @return iterable<string, array{string, int}> */
    public static function forkedWriters(): iterable
    {
        foreach (['csv', 'xls', 'xlsx', 'ods'] as $extension) {
            // All in the buffers, and enough for the thread that compresses.
            yield "$extension, 3 rows" => [$extension, 3];
            yield "$extension, 20000 rows" => [$extension, 20000];
        }
    }

    #[DataProvider('forkedWriters')]
    #[RequiresPhpExtension('pcntl')]
    public function testAWriterBelongsToTheProcessThatCreatedIt(string $extension, int $rows): void
    {
        // Spec §7.2 (#563): a child of pcntl_fork that uses the Writer gets an
        // error, at a row or at close(), without waiting forever; the parent
        // goes on and closes, whatever the children did.
        $dir = self::emptyDirectory();

        $output = self::php(<<<PHP
            \$writer = CellStream\\Writer::create('$dir/out.$extension');
            \$sheet = \$writer->addSheet('S');
            \$write = function (int \$from) use (\$sheet): void {
                for (\$i = \$from; \$i < \$from + $rows; \$i++) {
                    \$sheet->addRow([\$i, "text \$i"]);
                }
            };
            \$write(0);
            foreach (['exits', 'closes', 'writes'] as \$child) {
                if (pcntl_fork() === 0) {
                    pcntl_alarm(30);
                    try {
                        if (\$child === 'writes') {
                            \$write($rows);
                        }
                        if (\$child !== 'exits') {
                            \$writer->close();
                            echo "\$child: no error\\n";
                        }
                    } catch (CellStream\\IoFailure \$error) {
                        echo "\$child: {\$error->getMessage()}\\n";
                    }
                    exit(0);
                }
                pcntl_wait(\$status);
                echo "\$child: status \$status\\n";
            }
            \$write($rows);
            \$writer->close();
            PHP);

        $error = 'the Writer belongs to the process that created it: create another one in the child process';
        self::assertStringContainsString("closes: $error", $output);
        self::assertStringContainsString("writes: $error", $output);
        self::assertSame(3, substr_count($output, ': status 0'), $output);
        self::assertStringNotContainsString('no error', $output);
        // Nothing is lost when a child ends without close() (#845).
        self::assertStringNotContainsString('Warning', $output);
        self::assertSame(["out.$extension"], array_values(array_diff((array) scandir($dir), ['.', '..'])));
        $reader = Reader::open("$dir/out.$extension", format: $extension === 'csv' ? Format::Csv : null);
        $texts = [];
        foreach ($reader->firstSheet()->rows() as $row) {
            $texts[] = $row[1];
        }
        $reader->close();
        self::assertSame(array_map(static fn(int $i): string => "text $i", range(0, 2 * $rows - 1)), $texts);
        unlink("$dir/out.$extension");
        rmdir($dir);
    }

    public function testAUrlIsWrittenThroughTheStreamsOfPhp(): void
    {
        // Spec §7.2: php://output names no Format, so it is declared.
        ob_start();
        $writer = Writer::create('php://output', format: Format::Csv);
        $writer->addSheet('S')->addRow(['a', 1]);
        $writer->close();

        self::assertSame("a,1\r\n", ob_get_clean());
    }

    public function testPhpOutputNeedsTheFormatDeclared(): void
    {
        // Spec §7.2: a URL without an extension names no Format.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('the extension of $path names no Format: declare it with $format');
        Writer::create('php://output');
    }

    public function testCloseClosesTheStreamOfPhpSoThatAWriteFilterEmitsItsTail(): void
    {
        // Spec §7.2 and #460: the padding of base64 comes only on closing.
        $file = self::temporary('b64');
        $writer = Writer::create("php://filter/write=convert.base64-encode/resource=$file", format: Format::Csv);
        $writer->addSheet('S')->addRow(['a']);
        $writer->close();

        self::assertSame("a\r\n", base64_decode((string) file_get_contents($file), true));
    }

    public function testAWriteFilterGetsOneFlushOfClosing(): void
    {
        // Spec §7.2, trap of 7.13e: PHP frees the stream after our flush of
        // closing, and must not flush the filters a second time.
        stream_filter_register('cellstream.tail', TailFilter::class);
        $file = self::temporary('csv');
        $writer = Writer::create("php://filter/write=cellstream.tail/resource=$file", format: Format::Csv);
        $writer->addSheet('S')->addRow(['a']);
        $writer->close();

        self::assertSame("a\r\n!", file_get_contents($file));
    }

    public function testAnXlsxGoesToBase64ThroughAWriteFilter(): void
    {
        // #460: an xlsx in base64 without an API of its own.
        $file = self::temporary('b64');
        $writer = Writer::create("php://filter/write=convert.base64-encode/resource=$file", format: Format::Xlsx);
        $writer->addSheet('S')->addRow(['a', 1]);
        $writer->close();

        $reader = Reader::open('data://application/octet-stream;base64,' . file_get_contents($file));

        self::assertSame([1 => ['a', 1]], iterator_to_array($reader->sheet('S')->rows()));
    }

    public function testAnXlsxGoesToTheOutputBufferThroughPhpOutput(): void
    {
        // #460: ob_start() catches the xlsx of php://output.
        ob_start();
        $writer = Writer::create('php://output', format: Format::Xlsx);
        $writer->addSheet('S')->addRow(['a', 1]);
        $writer->close();
        $xlsx = (string) ob_get_clean();

        $reader = Reader::open('data://application/octet-stream;base64,' . base64_encode($xlsx));

        self::assertSame([1 => ['a', 1]], iterator_to_array($reader->sheet('S')->rows()));
    }

    public function testCloseReportsTheErrorOfTheStreamOfPhpAndPoisons(): void
    {
        // Spec §7.2, §8.2: close() closes the stream and reports its error.
        stream_wrapper_register('unflushable', UnflushableStream::class);
        try {
            $writer = Writer::create('unflushable://a', format: Format::Csv);
            $writer->addSheet('S')->addRow(['x']);
            try {
                $writer->close();
                self::fail('no exception');
            } catch (IoFailure $failure) {
                self::assertSame('cannot close the PHP stream', $failure->getMessage());
            }
            $writer->close();
            $this->expectException(InvalidUsage::class);
            $this->expectExceptionMessage('the object is unusable after an earlier error');
            $writer->addSheet('T');
        } finally {
            stream_wrapper_unregister('unflushable');
        }
    }

    /** The Sheet 'S' of a csv Writer that tearDown() closes. */
    private function sheet(): SheetWriter
    {
        $this->writer = Writer::create(self::temporary('csv'));

        return $this->writer->addSheet('S');
    }
}
