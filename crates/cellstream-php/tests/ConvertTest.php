<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Cell;
use CellStream\ConversionReport;
use CellStream\CsvOptions;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\Format;
use CellStream\FormulaErrorReason;
use CellStream\InvalidFormula;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\IoFailure;
use CellStream\LimitExceeded;
use CellStream\LossReason;
use CellStream\Reader;
use CellStream\Style;
use CellStream\StyleFidelity;
use CellStream\UnreadContent;
use CellStream\Writer;
use CellStream\WrongPassword;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

use function CellStream\convert;

/** `CellStream\convert` (spec §7.2): what a conversion loses is the matter of the Core (§6). */
final class ConvertTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    public function testAConversionGivesWhatTheTargetCannotHoldAsExceptions(): void
    {
        $to = self::temporary('xls');

        $report = convert(self::dice(), $to);

        // xls does not have RANDBETWEEN: the Cell keeps its value.
        self::assertSame([1 => [4]], self::rows($to));
        self::assertFalse($report->isEmpty());
        self::assertCount(1, $report->losses);
        self::assertSame(LossReason::Formula, $report->losses[0]->reason);
        self::assertSame(1, $report->losses[0]->count);
        self::assertCount(1, $report->losses[0]->first);
        $loss = $report->losses[0]->first[0];
        self::assertInstanceOf(InvalidFormula::class, $loss);
        self::assertSame(FormulaErrorReason::UnavailableFunction, $loss->getReason());
        self::assertSame(['Dice', 1, 1], [$loss->getSheet(), $loss->getRow(), $loss->getColumn()]);
        self::assertSame(__FILE__, $loss->getFile());
    }

    public function testNothingLostIsAnEmptyReport(): void
    {
        $report = convert(self::dice(), self::temporary('ods'));

        self::assertTrue($report->isEmpty());
        self::assertSame([], $report->losses);
        self::assertSame([], $report->unreadContents);
        self::assertFalse($report->unreadContentsIncomplete);
    }

    public function testEveryLossIsCountedAndTheFirstTenAreKept(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        $sheet = $writer->addSheet('S');
        for ($row = 0; $row < 12; $row++) {
            $sheet->addRow([new Cell(4, '=RANDBETWEEN(1,6)')]);
        }
        $writer->close();

        $losses = convert($from, self::temporary('xls'))->losses[0];

        self::assertSame(12, $losses->count);
        self::assertSame(range(1, 10), array_map(static fn($loss) => $loss->getRow(), $losses->first));
    }

    public function testStrictThrowsTheFirstLossAndLeavesTheTargetAsItWas(): void
    {
        $to = self::temporary('xls');
        file_put_contents($to, 'before');

        try {
            convert(self::dice(), $to, strict: true);
            self::fail('no exception');
        } catch (InvalidFormula $e) {
            self::assertSame('Dice', $e->getSheet());
        }
        self::assertSame('before', file_get_contents($to));
    }

    public function testValuesOnlyWritesNoFormula(): void
    {
        $to = self::temporary('xls');

        self::assertTrue(convert(self::dice(), $to, valuesOnly: true)->isEmpty());
        self::assertSame([1 => [4]], self::rows($to));
    }

    public function testTheUnreadContentsAreThoseOfTheReader(): void
    {
        $from = self::fixture('excel/unread-contents.xlsx');

        $report = convert($from, self::temporary('xlsx'));

        self::assertSame(Reader::open($from)->unreadContents(), $report->unreadContents);
        self::assertContains([UnreadContent::Image, 4], $report->unreadContents);
        self::assertFalse($report->isEmpty());
    }

    public function testAMissingPartMakesTheUnreadContentsIncomplete(): void
    {
        // Spec §6: this ods has no manifest, which tells the charts.
        $from = self::ods([]);

        $report = convert($from, self::temporary('xlsx'), strict: true);

        self::assertTrue($report->unreadContentsIncomplete);
        self::assertSame([], $report->unreadContents);
        self::assertFalse($report->isEmpty());
        unlink($from);
    }

    public function testTheCsvOptionsOfTheSourceAndOfTheTargetAreApart(): void
    {
        $from = self::temporary('csv');
        $to = self::temporary('csv');
        file_put_contents($from, "a;b\n");

        convert($from, $to, fromCsv: new CsvOptions(';'), toCsv: new CsvOptions('|', lineEnding: "\n"));

        self::assertSame("a|b\n", file_get_contents($to));
    }

    public function testTheFormatsCanBeDeclared(): void
    {
        $from = self::temporary('txt');
        $to = self::temporary('bin');
        file_put_contents($from, "a\n");

        convert($from, $to, fromFormat: Format::Csv, toFormat: Format::Ods);

        self::assertSame(Format::Ods, Reader::open($to)->format());
    }

    public function testACsvTakesTheSheetChosenByNameOrIndex(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        foreach (['A', 'B', 'C'] as $name) {
            $writer->addSheet($name)->addRow([$name]);
        }
        $writer->close();
        $to = self::temporary('csv');

        self::assertSame(LossReason::Sheet, convert($from, $to)->losses[0]->reason);
        self::assertSame("A\r\n", file_get_contents($to));
        self::assertTrue(convert($from, $to, csvSheet: 'b')->isEmpty());
        self::assertSame("B\r\n", file_get_contents($to));
        convert($from, $to, csvSheet: 2);
        self::assertSame("C\r\n", file_get_contents($to));
        // Ignored for the other File Formats, as in the Core.
        convert($from, self::temporary('xls'), csvSheet: -1);

        $this->expectException(InvalidUsage::class);
        convert($from, $to, csvSheet: -1);
    }

    public function testTheOptionsOfTheWriterReachTheTarget(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from, properties: new DocumentProperties(title: 'old', author: 'me'));
        $sheet = $writer->addSheet('S');
        for ($row = 0; $row < 2000; $row++) {
            $sheet->addRow([$row, "text $row"]);
        }
        $writer->close();
        $fast = self::temporary('xlsx');
        $small = self::temporary('xlsx');

        convert($from, $fast, properties: new DocumentProperties(title: 'new'), compression: 1);
        convert($from, $small, compression: 9, normalFont: 'Verdana', normalFontSize: 10);

        $properties = Reader::open($fast)->properties();
        self::assertSame(['new', 'me'], [$properties->title, $properties->author]);
        self::assertLessThan(filesize($fast), filesize($small));
        // The Cells have the font of the Workbook, which is no Style of theirs.
        self::assertSame([1, 'text 1'], self::rows($small)[2]);
    }

    public function testHalfANormalFontKeepsTheOtherHalfOfTheSource(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from, normalFont: 'Verdana', normalFontSize: 10);
        // Read back, a Cell names only what differs from the Normal font.
        $style = new Style(font: new Font(name: 'Calibri', size: 12));
        $writer->addSheet('S')->addRow([new Cell('x', style: $style)]);
        $writer->close();
        $to = self::temporary('xlsx');

        convert($from, $to, normalFontSize: 12);

        $font = iterator_to_array(Reader::open($to)->sheet('S')->cells())[1][0]?->style?->font;
        self::assertSame('Calibri', $font?->name);
        self::assertNull($font->size);
    }

    public function testRawDatesConvertsTheDatesToNumbers(): void
    {
        $from = self::temporary('xlsx');
        $writer = Writer::create($from);
        $writer->addSheet('S')->addRow([new \DateTimeImmutable('2026-12-26')]);
        $writer->close();
        $to = self::temporary('csv');

        convert($from, $to, rawDates: true);

        self::assertSame("46382\r\n", file_get_contents($to));
    }

    public function testAStyleRefusedIsALossOrWithStrictFidelityAnError(): void
    {
        $from = self::temporary('csv');
        file_put_contents($from, "a\n");
        // The font given is refused by xlsx, in both fidelities.
        foreach (StyleFidelity::cases() as $fidelity) {
            try {
                convert($from, self::temporary('xlsx'), styleFidelity: $fidelity, normalFont: str_repeat('a', 32));
                self::fail('no exception');
            } catch (\CellStream\Exception $e) {
                self::assertStringContainsString('31', $e->getMessage());
            }
        }

        $from = self::temporary('ods');
        $writer = Writer::create($from, normalFont: str_repeat('a', 32));
        $writer->addSheet('S')->addRow([1]);
        $writer->close();
        self::assertSame(LossReason::Style, convert($from, self::temporary('xlsx'))->losses[0]->reason);

        $this->expectException(\CellStream\Exception::class);
        convert($from, self::temporary('xlsx'), styleFidelity: StyleFidelity::Strict);
    }

    public function testAFileUrlIsAFile(): void
    {
        $from = self::temporary('csv');
        $to = self::temporary('csv');
        file_put_contents($from, "a\n");
        $url = static fn(string $path) => 'file:///' . ltrim(str_replace('\\', '/', $path), '/');

        convert($url($from), $url($to));

        self::assertSame("a\r\n", file_get_contents($to));
    }

    public function testAFileWithAPasswordNeedsOneForTheTargetOrItsRemoval(): void
    {
        // #32, user decision: a protected file never becomes readable by mistake.
        $from = self::fixture('excel/protection-encrypted.xlsx');
        $to = self::temporary('xlsx');
        file_put_contents($to, 'before');

        try {
            convert($from, $to, fromPassword: 'cellstream');
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertStringContainsString('the source has a password', $e->getMessage());
        }
        self::assertSame('before', file_get_contents($to));

        convert($from, $to, fromPassword: 'cellstream', toPassword: 'pàss€1');
        self::assertSame([1 => ['encrypted']], self::rows($to, 'pàss€1'));

        convert($from, $to, fromPassword: 'cellstream', removePassword: true);
        self::assertSame([1 => ['encrypted']], self::rows($to));

        $this->expectException(WrongPassword::class);
        convert($from, $to, fromPassword: 'wrong', removePassword: true);
    }

    public function testATooLongPasswordOfTheTargetIsALimit(): void
    {
        $this->expectException(LimitExceeded::class);
        convert(self::dice(), self::temporary('xlsx'), toPassword: str_repeat('a', 256));
    }

    /** @return iterable<string, array{array<string, string>, string}> */
    public static function passwordsNotUtf8(): iterable
    {
        yield 'of the source' => [['fromPassword' => "\xFF"], '$fromPassword is not UTF-8'];
        yield 'of the target' => [['toPassword' => "\xFF"], '$toPassword is not UTF-8'];
    }

    /** @param array<string, string> $password */
    #[DataProvider('passwordsNotUtf8')]
    public function testAPasswordThatIsNotUtf8IsAnInvalidValue(array $password, string $message): void
    {
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage($message);
        convert(...($password + ['from' => 'missing.csv', 'to' => 'missing-too.xlsx']));
    }

    public function testThePasswordsNeverShowInATrace(): void
    {
        $output = self::php(<<<'PHP'
            try {
                CellStream\convert('missing.xlsx', 'to.xlsx', fromPassword: 'secret', toPassword: 'secret');
            } catch (\Throwable $e) {
                foreach (array_slice($e->getTrace()[0]['args'], -2) as $argument) {
                    echo get_debug_type($argument), "\n";
                }
                echo $e;
            }
            PHP, ['zend.exception_ignore_args=0', 'zend.exception_string_param_max_len=100']);

        self::assertStringStartsWith("SensitiveParameterValue\nSensitiveParameterValue\n", $output);
        self::assertStringNotContainsString('secret', $output);
    }

    /** @return iterable<string, array{array<string, mixed>, string}> */
    public static function invalidOptions(): iterable
    {
        yield 'a source that is a URL' => [['from' => 'php://stdin'], '$from must be a file, not the URL php://stdin'];
        yield 'a target that is a URL' => [['to' => 'php://output'], '$to must be a file, not the URL php://output'];
        yield 'a NUL byte in the source' => [['from' => "a\0"], '$from must not contain any null bytes'];
        yield 'a NUL byte in the target' => [['to' => "a\0.csv"], '$to must not contain any null bytes'];
        yield 'a target of no Format' => [['to' => 'a.txt'], 'the extension of $to names no Format: declare it with $toFormat'];
        yield 'a budget too small' => [['memoryBudget' => 1], '$memoryBudget must be at least 1048576 bytes, 1 given'];
        yield 'a compression out of range' => [['compression' => 10], '$compression must be from 1 to 9, 10 given'];
        yield 'csv options of the source' => [
            ['fromCsv' => new CsvOptions('ab')],
            'CsvOptions::$delimiter must be one ASCII character, 2 bytes given',
        ];
        yield 'csv options of the target' => [
            ['toCsv' => new CsvOptions('ab')],
            'CsvOptions::$delimiter must be one ASCII character, 2 bytes given',
        ];
        yield 'a password for a csv' => [['toPassword' => 'a'], 'a csv cannot have a password'];
        yield 'an empty password' => [['to' => 'a.xlsx', 'toPassword' => ''], 'the password is empty'];
        yield 'a password given and removed' => [
            ['to' => 'a.xlsx', 'toPassword' => 'a', 'removePassword' => true],
            '$toPassword and $removePassword exclude each other',
        ];
    }

    /** @param array<string, mixed> $arguments */
    #[DataProvider('invalidOptions')]
    public function testAnInvalidOptionIsAValueError(array $arguments, string $message): void
    {
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage($message);
        // @phpstan-ignore argument.type
        convert(...($arguments + ['from' => 'missing.csv', 'to' => 'missing-too.csv']));
    }

    public function testTheSourceAsTargetIsAnInvalidUsage(): void
    {
        $from = self::dice();

        $this->expectException(InvalidUsage::class);
        convert($from, $from);
    }

    public function testAMissingSourceIsAnIoFailureThatPointsHere(): void
    {
        try {
            convert(self::temporaryPath('.xlsx'), self::temporary('csv'));
            self::fail('no exception');
        } catch (IoFailure $e) {
            self::assertSame(__FILE__, $e->getFile());
        }
    }

    public function testAValueTheTargetCannotHoldIsAnError(): void
    {
        $from = self::temporary('csv');
        file_put_contents($from, "a\x01\n");

        $this->expectException(InvalidValue::class);
        convert($from, self::temporary('ods'));
    }

    public function testAnErrorValueIsReplaced(): void
    {
        $from = self::temporary('csv');
        file_put_contents($from, "#CALC!\n");
        $to = self::temporary('xlsx');

        $report = convert($from, $to, fromCsv: new CsvOptions(inferTypes: true));

        self::assertSame(LossReason::ErrorValue, $report->losses[0]->reason);
        self::assertEquals([1 => [new ErrorValue('#VALUE!')]], self::rows($to));
    }

    public function testTheScalarArgumentsFollowTheModeOfTheCaller(): void
    {
        $from = self::dice();
        $to = self::temporary('csv');

        $report = Coercive::callFunction('CellStream\convert', $from, $to, compression: '5', csvSheet: 0.0);
        self::assertInstanceOf(ConversionReport::class, $report);

        $this->expectException(\TypeError::class);
        // @phpstan-ignore argument.type
        convert($from, $to, compression: '5');
    }

    /** A xlsx with a Formula of one Cell that xls does not have. */
    private static function dice(): string
    {
        $path = self::temporary('xlsx');
        $writer = Writer::create($path);
        $writer->addSheet('Dice')->addRow([new Cell(4, '=RANDBETWEEN(1,6)')], new Style(hAlign: \CellStream\HAlign::Center));
        $writer->close();

        return $path;
    }

    /** @return array<int, list<mixed>> */
    private static function rows(string $path, ?string $password = null): array
    {
        return iterator_to_array(Reader::open($path, password: $password)->firstSheet()->rows());
    }
}
