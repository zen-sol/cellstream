<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CsvOptions;
use CellStream\ErrorValue;
use CellStream\Format;
use CellStream\InvalidValue;
use CellStream\Reader;
use CellStream\Writer;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/**
 * Spec §7.2 (Q9, Q10, #691): the declared scalar arguments convert as in an
 * internal function of PHP, by the strict_types of the calling file. The
 * calls in coercive mode go through Coercive, a file without strict_types.
 */
final class CoercionTest extends TestCase
{
    use Workbooks;

    public function testACoerciveCallConvertsTheScalarArgumentsOfAConstructor(): void
    {
        $options = Coercive::new(CsvOptions::class, enclosure: 7, sepLine: 1, bom: '0', encoding: 1.5);
        $error = Coercive::new(ErrorValue::class, 7);
        $exception = Coercive::new(InvalidValue::class, 12, '3');

        self::assertSame(['7', true, false, '1.5'], [$options->enclosure, $options->sepLine, $options->bom, $options->encoding]);
        self::assertSame('7', $error->code);
        self::assertSame(['12', 3], [$exception->getMessage(), $exception->getCode()]);
    }

    public function testAStrictCallKeepsTheTypeError(): void
    {
        $this->expectException(\TypeError::class);

        // @phpstan-ignore argument.type
        new CsvOptions(sepLine: 1);
    }

    /**
     * A null for a non-nullable scalar is a TypeError even in coercive mode,
     * as in PHP 9 (§7.2, decision of the user 2026-12-16).
     *
     * @return iterable<string, array{class-string, string, array<mixed>}>
     */
    public static function nullArguments(): iterable
    {
        yield 'ErrorValue code' => [ErrorValue::class, '__construct', [null]];
        yield 'CsvOptions sepLine, with a default' => [CsvOptions::class, '__construct', ['sepLine' => null]];
        yield 'Reader::open path' => [Reader::class, 'open', [null]];
        yield 'Reader::open rawDates, with a default' => [Reader::class, 'open', [self::fixture('excel/dates-1900.xlsx'), 'rawDates' => null]];
    }

    /**
     * @param class-string $class
     * @param array<mixed> $arguments
     */
    #[DataProvider('nullArguments')]
    public function testACoerciveCallKeepsTheTypeErrorForANull(string $class, string $method, array $arguments): void
    {
        $this->expectException(\TypeError::class);

        $method === '__construct' ? Coercive::new($class, ...$arguments) : Coercive::call($class, $method, ...$arguments);
    }

    public function testACoerciveCallConvertsTheScalarArgumentsOfTheWriter(): void
    {
        $path = self::temporaryPath('.xlsx');
        $range = new class implements \Stringable {
            public function __toString(): string
            {
                return 'A1:B2';
            }
        };

        $writer = Coercive::call(Writer::class, 'create', new \SplFileInfo($path));
        self::assertInstanceOf(Writer::class, $writer);
        $sheet = Coercive::call($writer, 'addSheet', 2024);
        self::assertIsObject($sheet);
        Coercive::call($sheet, 'mergeCells', $range);
        // The values inside an array do not convert.
        Coercive::call($sheet, 'addRow', ['7']);
        $writer->close();

        $read = Reader::open($path);
        self::assertSame(['2024'], $read->sheetNames());
        $first = $read->firstSheet();
        self::assertSame([1 => ['7']], iterator_to_array($first->rows()));
        self::assertSame(['A1:B2'], $first->mergedRanges());
    }

    public function testACoerciveCallConvertsTheScalarArgumentsOfTheReader(): void
    {
        $reader = Coercive::call(Reader::class, 'open', new \SplFileInfo(self::fixture('excel/dates-1900.xlsx')), rawDates: 1);
        self::assertInstanceOf(Reader::class, $reader);
        $rows = Coercive::call(self::csv(), 'rows', '');
        $cells = Coercive::call(self::csv(), 'cells', 0);
        self::assertInstanceOf(\Iterator::class, $rows);
        self::assertInstanceOf(\Iterator::class, $cells);

        self::assertSame(1, $reader->firstSheet()->rows()->current()[1] ?? null);
        self::assertSame([1 => ['a'], 2 => [], 3 => ['b']], iterator_to_array($rows));
        self::assertSame(3, iterator_count($cells));
    }

    private static function csv(): \CellStream\Sheet
    {
        return Reader::open('data://text/plain;base64,' . base64_encode("a\n\nb\n"), format: Format::Csv)->firstSheet();
    }
}
