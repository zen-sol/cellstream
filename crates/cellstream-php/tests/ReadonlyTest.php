<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Border;
use CellStream\Borders;
use CellStream\BorderStyle;
use CellStream\Cell;
use CellStream\CsvOptions;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\Format;
use CellStream\HAlign;
use CellStream\Reader;
use CellStream\Style;
use CellStream\Underline;
use CellStream\VAlign;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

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
        $borders = new Borders($border, $border, $border, $border);
        $font = new Font('Arial', 11.5, true, false, Underline::Single, true, '#FF0000');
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
        );
        $date = new \DateTimeImmutable('2026-01-02');
        $url = 'data://text/plain;base64,' . base64_encode("a\n");
        $classes = [
            [Reader::open($url, format: Format::Csv)->firstSheet(), ['name', 'index', 'visibility', 'kind']],
            [new Cell(1, '=A1', $style), ['value', 'formula', 'hasFormula', 'style']],
            [new ErrorValue('#N/A'), ['code']],
            [new DocumentProperties('t', 's', 'a', 'k', 'd', 'l', $date, $date), [
                'title', 'subject', 'author', 'keywords', 'description', 'lastModifiedBy', 'created', 'modified',
            ]],
            [new CsvOptions(';', '"', '\\', 'UTF-8', "\r\n", true, true, true, ',', true), [
                'delimiter', 'enclosure', 'escape', 'encoding', 'lineEnding', 'sepLine', 'bom', 'inferTypes',
                'decimalSeparator', 'escapeFormulas',
            ]],
            [$style, [
                'font', 'fill', 'borders', 'hAlign', 'vAlign', 'wrapText', 'shrinkToFit', 'rotation', 'verticalText',
                'locked', 'hidden', 'numberFormat',
            ]],
            [$font, ['name', 'size', 'bold', 'italic', 'underline', 'strikethrough', 'color']],
            [$borders, ['top', 'right', 'bottom', 'left']],
            [$border, ['style', 'color']],
        ];
        foreach ($classes as [$object, $names]) {
            foreach ($names as $name) {
                yield $object::class . "::\$$name" => [$object, $name];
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
