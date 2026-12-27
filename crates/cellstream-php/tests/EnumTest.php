<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\ArrayKind;
use CellStream\BorderStyle;
use CellStream\Database;
use CellStream\DateOrder;
use CellStream\DiagonalDirection;
use CellStream\Format;
use CellStream\FormulaErrorReason;
use CellStream\HAlign;
use CellStream\LossReason;
use CellStream\PageOrientation;
use CellStream\Script;
use CellStream\SheetKind;
use CellStream\SheetVisibility;
use CellStream\StyleFidelity;
use CellStream\Underline;
use CellStream\UnreadContent;
use CellStream\VAlign;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class EnumTest extends TestCase
{
    public function testFormatIsBackedByTheExtension(): void
    {
        self::assertSame([Format::Csv, Format::Xls, Format::Xlsx, Format::Ods], Format::cases());
        self::assertSame(['csv', 'xls', 'xlsx', 'ods'], array_column(Format::cases(), 'value'));
        self::assertSame(Format::Xlsx, Format::from('xlsx'));
    }

    /** @return iterable<string, array{class-string<\UnitEnum>, list<string>}> */
    public static function pureEnums(): iterable
    {
        // The cases of spec §7, in its order.
        yield 'SheetVisibility' => [SheetVisibility::class, ['Visible', 'Hidden', 'VeryHidden']];
        yield 'PageOrientation' => [PageOrientation::class, ['Portrait', 'Landscape']];
        yield 'SheetKind' => [SheetKind::class, ['Worksheet', 'Chartsheet', 'DialogSheet', 'MacroSheet', 'VbModule']];
        yield 'UnreadContent' => [UnreadContent::class, [
            'Image', 'Chart', 'Comment', 'Macro', 'PivotTable',
            'DataValidation', 'ConditionalFormat', 'Table', 'DefinedName',
        ]];
        yield 'LossReason' => [LossReason::class, [
            'Formula', 'ErrorValue', 'Style', 'MergedRange', 'DocumentProperties', 'Sheet', 'Visibility', 'Character',
        ]];
        yield 'Database' => [Database::class, ['MySql', 'PostgreSql', 'Sqlite']];
        yield 'ArrayKind' => [ArrayKind::class, ['Dynamic', 'Classic']];
        yield 'FormulaErrorReason' => [FormulaErrorReason::class, [
            'Syntax', 'UnavailableFunction', 'ArgumentCount', 'UnsupportedReference', 'MissingSheet', 'Unsupported',
        ]];
        yield 'StyleFidelity' => [StyleFidelity::class, ['Approximate', 'Strict']];
        yield 'Underline' => [Underline::class, ['None', 'Single', 'Double', 'SingleAccounting', 'DoubleAccounting']];
        yield 'Script' => [Script::class, ['Baseline', 'Superscript', 'Subscript']];
        yield 'BorderStyle' => [BorderStyle::class, [
            'Thin', 'Medium', 'Dashed', 'Dotted', 'Thick', 'Double', 'Hair', 'MediumDashed',
            'DashDot', 'MediumDashDot', 'DashDotDot', 'MediumDashDotDot', 'SlantDashDot',
        ]];
        yield 'DiagonalDirection' => [DiagonalDirection::class, ['Up', 'Down', 'Both']];
        yield 'HAlign' => [HAlign::class, [
            'General', 'Left', 'Center', 'Right', 'Fill', 'Justify', 'CenterContinuous', 'Distributed',
        ]];
        yield 'VAlign' => [VAlign::class, ['Top', 'Center', 'Bottom', 'Justify', 'Distributed']];
        yield 'DateOrder' => [DateOrder::class, ['DayMonthYear', 'MonthDayYear', 'YearMonthDay']];
    }

    /**
     * @param class-string<\UnitEnum> $enum
     * @param list<string> $cases
     */
    #[DataProvider('pureEnums')]
    public function testThePureEnumsHaveTheCasesOfTheSpec(string $enum, array $cases): void
    {
        self::assertFalse((new \ReflectionEnum($enum))->isBacked());
        self::assertSame($cases, array_column($enum::cases(), 'name'));
    }
}
