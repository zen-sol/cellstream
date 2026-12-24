<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Cell;
use CellStream\Exception;
use CellStream\FormulaErrorReason;
use CellStream\InvalidFormula;
use CellStream\InvalidValue;
use CellStream\LimitExceeded;
use CellStream\Writer;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/** Spec §8.5 (#114): the exception of a Formula that cannot be written. */
final class InvalidFormulaTest extends TestCase
{
    use Workbooks;

    /** The exception of writing `$formula` in B1 of the only Sheet, `S`. */
    private static function refused(string $formula, string $extension): Exception
    {
        $writer = Writer::create(self::temporary($extension));
        $sheet = $writer->addSheet('S');
        try {
            $sheet->addRow([1, new Cell(1, $formula)]);
        } catch (Exception $e) {
            // The call had no effect: the Writer goes on.
            $writer->close();

            return $e;
        }
        try {
            $writer->close();
        } catch (Exception $e) {
            return $e;
        }
        self::fail('no exception');
    }

    /** @return iterable<string, array{string, string, FormulaErrorReason, int}> */
    public static function formulas(): iterable
    {
        yield 'syntax' => ['xlsx', '="è"+)', FormulaErrorReason::Syntax, 6];
        yield 'function' => ['xls', '=1+SORT(A1:A3)', FormulaErrorReason::UnavailableFunction, 4];
        yield 'arguments' => ['ods', '=1+ABS(1,2)', FormulaErrorReason::ArgumentCount, 4];
        yield 'reference' => ['xls', '=Total', FormulaErrorReason::UnsupportedReference, 2];
        yield 'Sheet' => ['xlsx', '=1+Missing!A1', FormulaErrorReason::MissingSheet, 4];
        yield 'element' => ['ods', '=SUM(A1#)', FormulaErrorReason::Unsupported, 6];
    }

    #[DataProvider('formulas')]
    public function testARefusedFormulaSaysWhyAndWhere(
        string $extension,
        string $formula,
        FormulaErrorReason $reason,
        int $position,
    ): void {
        $exception = self::refused($formula, $extension);

        self::assertInstanceOf(InvalidFormula::class, $exception);
        self::assertSame($reason, $exception->getReason());
        self::assertSame($position, $exception->getPosition());
        self::assertSame($position - 1, $exception->getPositionIndex());
        self::assertSame(['S', 1, 2], [$exception->getSheet(), $exception->getRow(), $exception->getColumn()]);
        self::assertStringContainsString("character $position", $exception->getMessage());
        self::assertSame(__FILE__, $exception->getFile());
        self::assertNotEmpty($exception->getTrace());
    }

    public function testACatchOfInvalidValueStillTakesIt(): void
    {
        // The constraint of #114: existing code keeps working.
        self::assertInstanceOf(InvalidValue::class, self::refused('=1+', 'xlsx'));
        self::assertSame(InvalidValue::class, get_parent_class(InvalidFormula::class));
        self::assertTrue((new \ReflectionClass(InvalidFormula::class))->isFinal());
    }

    public function testALimitOfAFormulaStaysLimitExceeded(): void
    {
        $exception = self::refused('=1+A65537', 'xls');

        self::assertSame(LimitExceeded::class, $exception::class);
        self::assertStringContainsString('character 4 of the formula', $exception->getMessage());
    }

    public function testAnotherInvalidValueIsNotAnInvalidFormula(): void
    {
        $writer = Writer::create(self::temporary('xlsx'));
        $sheet = $writer->addSheet('S');
        try {
            $sheet->addRow([new Cell(\NAN, '=A1')]);
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame(InvalidValue::class, $e::class);
        }
        $writer->close();
    }

    public function testOneConstructedByPhpHasNoReasonAndNoPosition(): void
    {
        $exception = new InvalidFormula('bad', 7);

        self::assertSame(['bad', 7], [$exception->getMessage(), $exception->getCode()]);
        self::assertNull($exception->getReason());
        self::assertNull($exception->getPosition());
        self::assertNull($exception->getPositionIndex());
        self::assertNull($exception->getRow());
    }

    public function testAMethodOfInvalidValueRefusesAnInvalidFormulaWithoutReadingItsMemory(): void
    {
        // The two classes keep different native data: only reflection can call
        // the method of the parent on the child.
        $this->expectException(\Throwable::class);
        (new \ReflectionMethod(InvalidValue::class, 'getRow'))->invoke(new InvalidFormula('bad'));
    }

    public function testInvalidValueIsOpenToAClassOfPhp(): void
    {
        $exception = new class ('mine', 3) extends InvalidValue {};

        self::assertSame(['mine', 3], [$exception->getMessage(), $exception->getCode()]);
        self::assertSame(__FILE__, $exception->getFile());
        self::assertNull($exception->getRow());
    }
}
