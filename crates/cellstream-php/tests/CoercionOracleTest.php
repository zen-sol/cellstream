<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CsvOptions;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\Reader;
use CellStream\Sheet;
use CellStream\Style;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/**
 * Spec §7.2 (Q9-Q11 of the Phase 9 grilling, #691): the oracle of the
 * conversion. Each value goes to a scalar argument of the Binding and to an
 * internal function of PHP with an argument of the same type, both called
 * from Coercive (coercive mode) and from Strict (strict_types=1): they give
 * the same value, or both the TypeError, with the same errors raised. A null
 * for a non-nullable argument is left out (§7.2, decision of the user).
 */
final class CoercionOracleTest extends TestCase
{
    use Workbooks;

    private const TYPES = ['string', 'int', 'bool', '?string', '?int', '?float', '?bool', 'int|string'];

    /** @return iterable<string, array{string, mixed, class-string<Coercive>|class-string<Strict>}> */
    public static function cases(): iterable
    {
        foreach (self::TYPES as $type) {
            foreach (self::values($type) as $name => $value) {
                yield "$type, $name, coercive" => [$type, $value, Coercive::class];
                yield "$type, $name, strict" => [$type, $value, Strict::class];
            }
        }
    }

    /**
     * @param class-string<Coercive>|class-string<Strict> $mode
     */
    #[DataProvider('cases')]
    public function testAScalarArgumentConvertsAsInAnInternalFunction(string $type, mixed $value, string $mode): void
    {
        self::assertSame(
            self::outcome(static fn(): mixed => self::oracle($type, $value, $mode)),
            self::outcome(static fn(): mixed => self::binding($type, $value, $mode)),
        );
    }

    /** @return iterable<string, mixed> */
    private static function values(string $type): iterable
    {
        $stringable = static fn(string $text): \Stringable => new class ($text) implements \Stringable {
            public function __construct(private readonly string $text) {}

            public function __toString(): string
            {
                return $this->text;
            }
        };

        // array_column, the oracle of int|string, reads a numeric string as
        // its int key: the strings, which int|string takes as they are, stay
        // out of the union, and its Stringable names a Sheet.
        if ($type !== 'int|string') {
            yield 'string' => 'abc';
            yield 'empty string' => '';
            yield 'integer string' => '7';
            yield 'zero string' => '0';
            yield 'leading whitespace' => ' 7';
            yield 'trailing whitespace' => '7 ';
            yield 'leading-numeric string' => '7abc';
            yield 'float string' => '1.5';
            yield 'exponent string' => '1e3';
            yield 'Stringable' => $stringable('7');
        } else {
            yield 'Stringable' => $stringable('veryhidden');
        }
        yield 'int' => 7;
        yield 'zero' => 0;
        yield 'negative int' => -3;
        yield 'PHP_INT_MAX' => PHP_INT_MAX;
        yield 'integral float' => 1.0;
        yield 'fractional float' => 1.5;
        yield 'negative zero' => -0.0;
        yield 'float past the ints' => 1e20;
        yield 'INF' => INF;
        yield 'NAN' => NAN;
        yield 'true' => true;
        yield 'false' => false;
        yield 'array' => [];
        yield 'object' => new \stdClass();
        if ($type[0] === '?') {
            yield 'null' => null;
        }
    }

    /**
     * The value of `$value` for an internal function with an argument of `$type`.
     *
     * @param class-string<Coercive>|class-string<Strict> $mode
     */
    private static function oracle(string $type, mixed $value, string $mode): mixed
    {
        // A nullable argument of PHP takes a null as it is, and converts any
        // other value as the type without null.
        if ($type[0] === '?') {
            return $value === null ? null : self::oracle(substr($type, 1), $value, $mode);
        }

        return match ($type) {
            'string' => $mode::callFunction('str_repeat', $value, 1),
            'int' => $mode::callFunction('intdiv', $value, 1),
            'float' => $mode::callFunction('fdiv', $value, 1),
            // `$preserve_keys` of array_slice keeps the key 1 only when true.
            'bool' => array_key_first(self::arrayOf($mode::callFunction('array_slice', [1 => 1], 0, null, $value))) === 1,
            // array_column takes an int as an index and a string as a name, as sheet().
            'int|string' => self::arrayOf($mode::callFunction('array_column', [self::sheetKeys()], $value))[0] ?? null,
            default => throw new \LogicException("no oracle for $type"),
        };
    }

    /**
     * The value of `$value` for an argument of `$type` of the Binding.
     *
     * @param class-string<Coercive>|class-string<Strict> $mode
     */
    private static function binding(string $type, mixed $value, string $mode): mixed
    {
        return match ($type) {
            'string' => $mode::new(ErrorValue::class, $value)->code,
            'int' => $mode::new(InvalidValue::class, '', $value)->getCode(),
            'bool' => $mode::new(CsvOptions::class, sepLine: $value)->sepLine,
            '?string' => $mode::new(DocumentProperties::class, title: $value)->title,
            '?int' => $mode::new(Style::class, rotation: $value)->rotation,
            '?float' => $mode::new(Font::class, size: $value)->size,
            '?bool' => $mode::new(Style::class, locked: $value)->locked,
            'int|string' => self::sheetName($mode, $value),
            default => throw new \LogicException("no argument for $type"),
        };
    }

    /**
     * The name of the Sheet that sheet() opens, or null when there is none.
     *
     * @param class-string<Coercive>|class-string<Strict> $mode
     */
    private static function sheetName(string $mode, mixed $nameOrIndex): ?string
    {
        try {
            $sheet = $mode::call(Reader::open(self::fixture('excel/sheets.xls')), 'sheet', $nameOrIndex);
        } catch (InvalidUsage) {
            return null;
        }
        self::assertInstanceOf(Sheet::class, $sheet);

        return $sheet->name;
    }

    /**
     * The Sheet names of the fixture, keyed by index and by name.
     *
     * @return array<int|string, string>
     */
    private static function sheetKeys(): array
    {
        $names = Reader::open(self::fixture('excel/sheets.xls'))->sheetNames();

        return $names + array_combine($names, $names);
    }

    /** @return array<mixed> */
    private static function arrayOf(mixed $value): array
    {
        self::assertIsArray($value);

        return $value;
    }

    /**
     * The value exported, or the TypeError, and the levels of the errors raised.
     *
     * @param \Closure(): mixed $call
     * @return array{string, list<int>}
     */
    private static function outcome(\Closure $call): array
    {
        $levels = [];
        set_error_handler(static function (int $level) use (&$levels): bool {
            $levels[] = $level;

            return true;
        });
        try {
            $value = var_export($call(), true);
        } catch (\TypeError) {
            $value = \TypeError::class;
        } finally {
            restore_error_handler();
        }

        return [$value, $levels];
    }
}
