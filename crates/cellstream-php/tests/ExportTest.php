<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Cell;
use CellStream\ConversionReport;
use CellStream\CsvOptions;
use CellStream\Database;
use CellStream\ErrorValue;
use CellStream\Export;
use CellStream\Format;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\IoFailure;
use CellStream\LimitExceeded;
use CellStream\LossReason;
use CellStream\Writer;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/** `CellStream\Export` (spec §7.2): what each format looks like is the matter of the Core (§6). */
final class ExportTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    public function testJsonHasEveryWorksheetWithItsFormulas(): void
    {
        $to = self::temporary('json');

        $report = Export::json(self::orders(), $to, headerRow: 2);

        self::assertTrue($report->isEmpty());
        self::assertSame(['sheets' => [
            ['name' => 'Orders', 'rows' => [
                ['row' => 3, 'values' => ['Customer' => 'Ada', 'Total' => 12.5], 'formulas' => ['Total' => '=5*2.5']],
                ['row' => 4, 'values' => ['Customer' => "L'Aquila", 'Total' => null]],
            ]],
            ['name' => 'Notes', 'rows' => []],
        ]], json_decode((string) file_get_contents($to), true, flags: JSON_THROW_ON_ERROR));
    }

    public function testMarkdownHasEveryWorksheet(): void
    {
        $to = self::temporary('md');

        Export::markdown(self::orders(), $to, 2, valuesOnly: true);

        self::assertSame(
            "## Orders\n\n| Customer | Total |\n| --- | --- |\n| Ada | 12.5 |\n| L'Aquila |  |\n\n## Notes\n",
            file_get_contents($to),
        );
    }

    public function testTheFormatsOfOneSheet(): void
    {
        $from = self::orders();
        $to = self::temporary('txt');

        Export::jsonLines($from, $to, 2, 'orders');
        self::assertSame(
            "{\"Customer\": \"Ada\", \"Total\": 12.5}\n{\"Customer\": \"L'Aquila\", \"Total\": null}\n",
            file_get_contents($to),
        );

        Export::tsv($from, $to, 2, 0);
        self::assertSame("Customer\tTotal\r\nAda\t12.5\r\nL'Aquila\t\r\n", file_get_contents($to));

        self::assertTrue(Export::xml($from, $to, 2, 0)->isEmpty());
        $xml = (string) file_get_contents($to);
        self::assertStringContainsString('<value name="Total" type="number" formula="=5*2.5">12.5</value>', $xml);
    }

    public function testATsvEscapesTheFormulasOnlyOnRequest(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        $writer->addSheet('S')->addRow(['=1+1', -2]);
        $writer->close();
        $to = self::temporary('tsv');

        Export::tsv($from, $to, null, 0);
        self::assertSame("=1+1\t-2\r\n", file_get_contents($to));

        Export::tsv($from, $to, null, 0, escapeFormulas: true);
        self::assertSame("'=1+1\t-2\r\n", file_get_contents($to));
    }

    public function testSqlHasTheQuotesOfTheDatabase(): void
    {
        $from = self::orders();
        $to = self::temporary('sql');

        Export::sql($from, $to, 2, 0, Database::Sqlite, 'my orders');
        self::assertSame(
            "BEGIN;\n"
            . "INSERT INTO \"my orders\" (\"Customer\", \"Total\") VALUES ('Ada', 12.5);\n"
            . "INSERT INTO \"my orders\" (\"Customer\", \"Total\") VALUES ('L''Aquila', NULL);\n"
            . "COMMIT;\n",
            file_get_contents($to),
        );

        Export::sql($from, $to, 2, 0, Database::MySql, 'orders');
        self::assertStringContainsString('INSERT INTO `orders` (`Customer`, `Total`)', (string) file_get_contents($to));
        self::assertStringStartsWith("SET NAMES utf8mb4;\n", (string) file_get_contents($to));

        Export::sql($from, $to, 2, 0, Database::PostgreSql, 'orders');
        self::assertStringStartsWith("SET client_encoding = 'UTF8';\n", (string) file_get_contents($to));
    }

    public function testWithoutAHeaderEveryRowIsExported(): void
    {
        $to = self::temporary('jsonl');

        Export::jsonLines(self::orders(), $to, null, 1);

        self::assertSame("{\"A\": \"a note\"}\n", file_get_contents($to));
    }

    public function testAFormulaIsALossOfAFormatWithoutThemOrNotWithValuesOnly(): void
    {
        $from = self::orders();
        $to = self::temporary('tsv');

        $losses = Export::tsv($from, $to, 2, 0)->losses;

        self::assertCount(1, $losses);
        self::assertSame([LossReason::Formula, 1], [$losses[0]->reason, $losses[0]->count]);
        $loss = $losses[0]->first[0];
        self::assertSame(['Orders', 3, 2], [$loss->getSheet(), $loss->getRow(), $loss->getColumn()]);
        self::assertTrue(Export::tsv($from, $to, 2, 0, valuesOnly: true)->isEmpty());
    }

    public function testACharacterTheFormatCannotHoldIsALossOrWithStrictAnError(): void
    {
        $from = self::temporary('csv');
        $to = self::temporary('xml');
        file_put_contents($from, "a\x01\n");

        self::assertSame(LossReason::Character, Export::xml($from, $to, null, 0)->losses[0]->reason);
        self::assertStringContainsString('<value name="A" type="null"/>', (string) file_get_contents($to));

        file_put_contents($to, 'before');
        try {
            Export::xml($from, $to, null, 0, strict: true);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame([1, 1], [$e->getRow(), $e->getColumn()]);
        }
        self::assertSame('before', file_get_contents($to));
    }

    public function testAnErrorValueIsNull(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        $writer->addSheet('S')->addRow([new ErrorValue('#N/A')]);
        $writer->close();
        $to = self::temporary('jsonl');

        self::assertSame(LossReason::ErrorValue, Export::jsonLines($from, $to, null, 0)->losses[0]->reason);
        self::assertSame("{\"A\": null}\n", file_get_contents($to));
    }

    public function testTheOptionsOfTheReaderReachTheSource(): void
    {
        $from = self::temporary('txt');
        $to = self::temporary('jsonl');
        file_put_contents($from, "1;x\n");
        Export::jsonLines($from, $to, null, 0, fromFormat: Format::Csv, fromCsv: new CsvOptions(';', inferTypes: true));
        self::assertSame("{\"A\": 1, \"B\": \"x\"}\n", file_get_contents($to));

        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        $writer->addSheet('S')->addRow([new \DateTimeImmutable('2026-12-26')]);
        $writer->close();
        Export::jsonLines($from, $to, null, 0, rawDates: true, memoryBudget: 16 << 20, tempDir: sys_get_temp_dir());
        self::assertSame("{\"A\": 46382}\n", file_get_contents($to));
    }

    /** @return iterable<string, array{\Closure(string, string, bool): ConversionReport}> */
    public static function passwordExports(): iterable
    {
        $password = 'cellstream';
        yield 'json' => [static fn(string $from, string $to, bool $remove) => Export::json($from, $to, null, fromPassword: $password, removePassword: $remove)];
        yield 'jsonLines' => [static fn(string $from, string $to, bool $remove) => Export::jsonLines($from, $to, null, 0, fromPassword: $password, removePassword: $remove)];
        yield 'markdown' => [static fn(string $from, string $to, bool $remove) => Export::markdown($from, $to, null, fromPassword: $password, removePassword: $remove)];
        yield 'sql' => [static fn(string $from, string $to, bool $remove) => Export::sql($from, $to, null, 0, Database::Sqlite, 't', fromPassword: $password, removePassword: $remove)];
        yield 'tsv' => [static fn(string $from, string $to, bool $remove) => Export::tsv($from, $to, null, 0, fromPassword: $password, removePassword: $remove)];
        yield 'xml' => [static fn(string $from, string $to, bool $remove) => Export::xml($from, $to, null, 0, fromPassword: $password, removePassword: $remove)];
    }

    /** @param \Closure(string, string, bool): ConversionReport $export */
    #[DataProvider('passwordExports')]
    public function testAFileWithAPasswordIsExportedOnlyOnPurpose(\Closure $export): void
    {
        $from = self::fixture('excel/protection-encrypted.xlsx');
        $to = self::temporary('txt');

        try {
            $export($from, $to, false);
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertStringContainsString('the source has a password', $e->getMessage());
        }
        self::assertFileDoesNotExist($to);

        $export($from, $to, true);
        self::assertStringContainsString('encrypted', (string) file_get_contents($to));
    }

    public function testThePasswordNeverShowsInATrace(): void
    {
        $output = self::php(<<<'PHP'
            use CellStream\{Database, Export};
            $exports = [
                fn() => Export::json('missing.xlsx', 'to', 1, fromPassword: 'secret'),
                fn() => Export::jsonLines('missing.xlsx', 'to', 1, 0, fromPassword: 'secret'),
                fn() => Export::markdown('missing.xlsx', 'to', 1, fromPassword: 'secret'),
                fn() => Export::sql('missing.xlsx', 'to', 1, 0, Database::Sqlite, 't', fromPassword: 'secret'),
                fn() => Export::tsv('missing.xlsx', 'to', 1, 0, fromPassword: 'secret'),
                fn() => Export::xml('missing.xlsx', 'to', 1, 0, fromPassword: 'secret'),
            ];
            foreach ($exports as $export) {
                try {
                    $export();
                } catch (\Throwable $e) {
                    echo $e, "\n";
                }
            }
            PHP, ['zend.exception_ignore_args=0', 'zend.exception_string_param_max_len=100']);

        self::assertSame(6, substr_count($output, 'SensitiveParameterValue'), $output);
        self::assertStringNotContainsString('secret', $output);
    }

    public function testTheHeaderAndTheSheetAreRequired(): void
    {
        foreach (['json' => 3, 'jsonLines' => 4, 'markdown' => 3, 'sql' => 6, 'tsv' => 4, 'xml' => 4] as $name => $required) {
            self::assertSame($required, (new \ReflectionMethod(Export::class, $name))->getNumberOfRequiredParameters(), $name);
        }

        $this->expectException(\ArgumentCountError::class);
        // @phpstan-ignore arguments.count
        Export::json('missing.csv', 'missing-too.json');
    }

    /** @return iterable<string, array{array<string, mixed>, class-string<\Throwable>, string}> */
    public static function invalidArguments(): iterable
    {
        yield 'a header 0' => [['headerRow' => 0], \ValueError::class, 'headerRow: 0 is not a row number from 1'];
        yield 'a header past the last row' => [['headerRow' => 4_294_967_297], LimitExceeded::class, 'headerRow: 4294967297 is past row'];
        yield 'a negative Sheet' => [['sheet' => -1], InvalidUsage::class, 'the Workbook has no Sheet at index -1'];
        yield 'a source that is a URL' => [['from' => 'php://stdin'], \ValueError::class, '$from must be a file, not the URL php://stdin'];
        yield 'a target that is a URL' => [['to' => 'php://output'], \ValueError::class, '$to must be a file, not the URL php://output'];
        yield 'a budget too small' => [['memoryBudget' => 1], \ValueError::class, '$memoryBudget must be at least 1048576 bytes, 1 given'];
        yield 'csv options' => [
            ['fromCsv' => new CsvOptions('ab')],
            \ValueError::class,
            'CsvOptions::$delimiter must be one ASCII character, 2 bytes given',
        ];
        yield 'a password that is not UTF-8' => [['fromPassword' => "\xFF"], InvalidValue::class, '$fromPassword is not UTF-8'];
        yield 'a table that is not UTF-8' => [['table' => "\xFF"], InvalidValue::class, '$table is not UTF-8'];
        yield 'a table without a name' => [['table' => ''], InvalidUsage::class, 'cannot be the name of a table'];
        yield 'a missing source' => [[], IoFailure::class, "cannot open '" . getcwd() . \DIRECTORY_SEPARATOR . "missing.csv'"];
    }

    /**
     * @param array<string, mixed> $arguments
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('invalidArguments')]
    public function testAnInvalidArgumentIsRefused(array $arguments, string $class, string $message): void
    {
        $this->expectException($class);
        $this->expectExceptionMessage($message);
        // @phpstan-ignore argument.type
        Export::sql(...($arguments + [
            'from' => 'missing.csv',
            'to' => 'missing-too.sql',
            'headerRow' => 1,
            'sheet' => 0,
            'database' => Database::Sqlite,
            'table' => 't',
        ]));
    }

    public function testTheScalarArgumentsFollowTheModeOfTheCaller(): void
    {
        $from = self::orders();
        $to = self::temporary('tsv');

        self::assertInstanceOf(ConversionReport::class, Coercive::call(Export::class, 'tsv', $from, $to, '2', 0.0));

        $this->expectException(\TypeError::class);
        // @phpstan-ignore argument.type
        Export::tsv($from, $to, '2', 0);
    }

    public function testAnExportCannotBeInstantiated(): void
    {
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');
        new Export();
    }

    /** A xlsx with a title above the header, a Formula, and a second Sheet of one row. */
    private static function orders(): string
    {
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $sheet = $writer->addSheet('Orders');
        $sheet->addRow(['Orders of today', null, 'wider']);
        $sheet->addRow(['Customer', 'Total']);
        $sheet->addRow(['Ada', new Cell(12.5, '=5*2.5')]);
        $sheet->addRow(["L'Aquila"]);
        $writer->addSheet('Notes')->addRow(['a note']);
        $writer->close();

        return $path;
    }
}
