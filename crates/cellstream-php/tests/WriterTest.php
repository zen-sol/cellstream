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

final class WriterTest extends TestCase
{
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

    public function testAStringThatIsNotUtf8IsAnInvalidValue(): void
    {
        // Spec §7.1 (7.13a, user decision): the Core takes only UTF-8.
        $writer = Writer::create(self::temporary('xlsx'));
        try {
            $writer->addSheet("\xff");
            self::fail('no exception');
        } catch (InvalidValue $e) {
            self::assertSame('the name of a Sheet is not UTF-8', $e->getMessage());
        }
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('a string is not UTF-8');
        $writer->addSheet('S')->addRow(["caf\xe9"]);
    }

    /** @return iterable<string, array{int|float, string}> */
    public static function numbersWithoutANumber(): iterable
    {
        yield '2^53 + 1' => [2 ** 53 + 1, 'the int 9007199254740993 is beyond ±2^53'];
        yield '-2^53 - 1' => [-(2 ** 53) - 1, 'the int -9007199254740993 is beyond ±2^53'];
        yield 'NAN' => [NAN, 'NaN'];
        yield 'INF' => [INF, 'inf'];
    }

    #[DataProvider('numbersWithoutANumber')]
    public function testANumberTheFormatsCannotHoldIsAnInvalidValue(int|float $number, string $message): void
    {
        // Spec §7.1: InvalidValue for an int beyond ±2^53, NAN, INF.
        $sheet = Writer::create(self::temporary('csv'))->addSheet('S');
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
        $sheet = Writer::create(self::temporary('csv'))->addSheet('S');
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
        $sheet = Writer::create(self::temporary('csv'))->addSheet('S');
        $this->expectException(InvalidValue::class);
        $this->expectExceptionMessage('a DateInterval with years or months and no days of diff() has no fixed length');
        $sheet->addRow([new \DateInterval($interval)]);
    }

    public function testADateIntervalBeyondAnI64OfMicrosecondsIsAnInvalidValue(): void
    {
        // Spec §5.1: a Duration is microseconds in an i64.
        $interval = new \DateInterval('PT0S');
        $interval->h = PHP_INT_MAX;
        $sheet = Writer::create(self::temporary('csv'))->addSheet('S');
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
    }

    #[DataProvider('valuesWithoutAMapping')]
    public function testAValueSection71DoesNotMapIsATypeError(mixed $value): void
    {
        // Spec §7.2 (Q6): \TypeError for a value that §7.1 does not map.
        $sheet = Writer::create(self::temporary('csv'))->addSheet('S');
        $this->expectException(\TypeError::class);
        $this->expectExceptionMessage('a value of $values has a type §7.1 does not map');
        $sheet->addRow([$value]);
    }

    public function testAWriterComesOnlyFromCreate(): void
    {
        // Spec §7.2 (7.10): new throws the \Exception of ext-php-rs.
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');
        new Writer();
    }

    private static function temporary(string $extension): string
    {
        $path = sys_get_temp_dir() . '/cellstream-' . uniqid() . ".$extension";
        register_shutdown_function(static fn() => @unlink($path));

        return $path;
    }
}
