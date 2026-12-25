<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\ArrayKind;
use CellStream\Border;
use CellStream\Borders;
use CellStream\BorderStyle;
use CellStream\Cell;
use CellStream\ConversionReport;
use CellStream\CsvOptions;
use CellStream\DateOrder;
use CellStream\Diagonal;
use CellStream\DiagonalDirection;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\Format;
use CellStream\HAlign;
use CellStream\Losses;
use CellStream\Reader;
use CellStream\RichText;
use CellStream\Script;
use CellStream\Sheet;
use CellStream\Style;
use CellStream\TextRun;
use CellStream\Underline;
use CellStream\VAlign;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

use function CellStream\convert;

/** The oracle: a PHP class with a `readonly` property (spec §7.2, #468). */
final class ReadonlyOracle
{
    public function __construct(public readonly mixed $p) {}
}

final class ReadonlyTest extends TestCase
{
    /** @return iterable<string, array{object, string}> */
    public static function properties(): iterable
    {
        $border = new Border(BorderStyle::Thin, '#000000');
        $diagonal = new Diagonal(DiagonalDirection::Both, $border);
        $borders = new Borders($border, $border, $border, $border, $diagonal);
        $font = new Font('Arial', 11.5, true, false, Underline::Single, true, '#FF0000', Script::Superscript);
        $style = new Style(
            $font,
            '#00FF00',
            $borders,
            HAlign::Center,
            VAlign::Top,
            true,
            false,
            45,
            false,
            true,
            false,
            'General',
            2,
        );
        $date = new \DateTimeImmutable('2026-01-02');
        $url = 'data://text/plain;base64,' . base64_encode("a\n");
        $to = (string) tempnam(sys_get_temp_dir(), 'cellstream');
        $report = convert(__DIR__ . '/../../cellstream/tests/files/excel/sheets.xlsx', $to, Format::Xlsx, Format::Csv);
        unlink($to);
        $objects = [
            Sheet::class => Reader::open($url, format: Format::Csv)->firstSheet(),
            Cell::class => new Cell(1, '=A1', $style, ArrayKind::Classic, 'A1:A2'),
            RichText::class => new RichText(['a', new TextRun('b', $font)]),
            TextRun::class => new TextRun('b', $font),
            ErrorValue::class => new ErrorValue('#N/A'),
            DocumentProperties::class => new DocumentProperties('t', 's', 'a', 'k', 'd', 'l', $date, $date, 'c', 'm', 'o', 's', ['n' => 1]),
            CsvOptions::class => new CsvOptions(';', '"', '\\', 'UTF-8', "\r\n", true, true, true, ',', true, DateOrder::DayMonthYear, '/', '.'),
            Style::class => $style,
            Font::class => $font,
            Borders::class => $borders,
            Border::class => $border,
            Diagonal::class => $diagonal,
            ConversionReport::class => $report,
            Losses::class => $report->losses[0],
        ];
        foreach (get_declared_classes() as $class) {
            $reflection = new \ReflectionClass($class);
            $properties = $reflection->getProperties(\ReflectionProperty::IS_PUBLIC);
            // isInternal: the classes of the extension, not those of these tests in CellStream\Tests.
            if (
                !str_starts_with($class, 'CellStream\\')
                || !$reflection->isInternal()
                || $reflection->isEnum()
                || $properties === []
            ) {
                continue;
            }
            self::assertArrayHasKey($class, $objects, "$class has public properties and no object to test");
            foreach ($properties as $property) {
                yield "$class::\${$property->getName()}" => [$objects[$class], $property->getName()];
            }
        }
    }

    /** Every operation that writes the property throws what PHP throws for a `readonly` one, and keeps it. */
    #[DataProvider('properties')]
    public function testAPropertyCannotBeModified(object $object, string $property): void
    {
        $value = $object->$property;
        $operations = [
            'the same value' => static fn(object $o, string $p) => $o->$p = $o->$p,
            'null' => static fn(object $o, string $p) => $o->$p = null,
            'another type' => static fn(object $o, string $p) => $o->$p = new \stdClass(),
            // @phpstan-ignore assignOp.invalid
            '+=' => static fn(object $o, string $p) => $o->$p += 1,
            // @phpstan-ignore assignOp.invalid
            '.=' => static fn(object $o, string $p) => $o->$p .= 'x',
        ];
        // PHP converts the array first, with a warning.
        if (is_array($value)) {
            unset($operations['.=']);
        }
        if (is_int($value) || is_float($value)) {
            // @phpstan-ignore postInc.type
            $operations['++'] = static fn(object $o, string $p) => $o->$p++;
            // @phpstan-ignore postDec.type
            $operations['--'] = static fn(object $o, string $p) => $o->$p--;
        }

        foreach ($operations as $label => $operation) {
            $expected = self::thrown(static fn() => $operation(new ReadonlyOracle($value), 'p'));
            $expected[1] = str_replace(ReadonlyOracle::class . '::$p', $object::class . "::\$$property", $expected[1]);

            self::assertSame($expected, self::thrown(static fn() => $operation($object, $property)), $label);
            self::assertSame($value, $object->$property, $label);
        }
    }

    /** @return array{class-string, string} */
    private static function thrown(\Closure $operation): array
    {
        try {
            $operation();
        } catch (\Throwable $e) {
            return [$e::class, $e->getMessage()];
        }
        self::fail('nothing was thrown');
    }
}
