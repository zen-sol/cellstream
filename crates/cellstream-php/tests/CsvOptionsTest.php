<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CsvOptions;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

use function CellStream\Internal\csv_read_options;
use function CellStream\Internal\csv_write_options;

final class CsvOptionsTest extends TestCase
{
    public function testTheDefaultsAreThoseOfTheSpec(): void
    {
        // Spec §7, §9.4.
        self::assertSame([
            'delimiter' => null, 'enclosure' => '"', 'escape' => null, 'encoding' => 'UTF-8',
            'lineEnding' => "\r\n", 'sepLine' => false, 'bom' => false, 'inferTypes' => false,
            'decimalSeparator' => '.', 'escapeFormulas' => false,
        ], self::properties(new CsvOptions()));
    }

    public function testTheConstructorKeepsAnyStringWithoutValidatingIt(): void
    {
        // Spec §7.2: the check is on opening; a string that is not UTF-8 too.
        $options = new CsvOptions(
            delimiter: 'ab',
            enclosure: "\xFF",
            escape: '',
            encoding: "\xE9t\xE9",
            lineEnding: "\t",
            sepLine: true,
            bom: true,
            inferTypes: true,
            decimalSeparator: '',
            escapeFormulas: true,
        );

        self::assertSame([
            'delimiter' => 'ab', 'enclosure' => "\xFF", 'escape' => '', 'encoding' => "\xE9t\xE9",
            'lineEnding' => "\t", 'sepLine' => true, 'bom' => true, 'inferTypes' => true,
            'decimalSeparator' => '', 'escapeFormulas' => true,
        ], self::properties($options));
    }

    public function testWritingAPropertyThrowsAndKeepsIt(): void
    {
        $options = new CsvOptions(delimiter: ';');

        try {
            // @phpstan-ignore property.readOnlyAssignOutOfClass
            $options->delimiter = ',';
            self::fail('the delimiter was written');
        } catch (\Exception $e) {
            self::assertStringStartsWith('No setter available', $e->getMessage());
        }
        self::assertSame(';', $options->delimiter);
    }

    public function testTheDefaultsAreValidForReadingAndWriting(): void
    {
        $this->expectNotToPerformAssertions();

        csv_read_options(new CsvOptions());
        csv_write_options(new CsvOptions());
    }

    /** @return iterable<string, array{CsvOptions, string}> */
    public static function invalidOptions(): iterable
    {
        // Spec §9.4: one ASCII character, never CR or LF, all different.
        yield 'two characters' => [new CsvOptions(delimiter: ';;'), 'CsvOptions::$delimiter must be one ASCII character, 2 bytes given'];
        yield 'empty' => [new CsvOptions(escape: ''), 'CsvOptions::$escape must be one ASCII character, 0 bytes given'];
        yield 'not ASCII' => [new CsvOptions(enclosure: "\xFF"), "the csv enclosure 'ÿ' is not an ASCII character"];
        yield 'not ASCII in UTF-8' => [new CsvOptions(delimiter: '§'), 'CsvOptions::$delimiter must be one ASCII character, 2 bytes given'];
        yield 'LF' => [new CsvOptions(delimiter: "\n"), 'the csv delimiter cannot be CR or LF'];
        yield 'a null delimiter is a comma' => [new CsvOptions(enclosure: ','), 'the csv delimiter and enclosure are the same character'];
        yield 'decimal separator' => [new CsvOptions(decimalSeparator: ' '), "the csv decimal separator ' ' is neither '.' nor ','"];
        yield 'two-character decimal separator' => [new CsvOptions(decimalSeparator: '.0'), 'CsvOptions::$decimalSeparator must be one ASCII character, 2 bytes given'];
        yield 'unknown encoding' => [new CsvOptions(encoding: 'klingon'), 'klingon'];
        yield 'encoding not UTF-8' => [new CsvOptions(encoding: "utf-8\xFF"), 'utf-8'];
    }

    #[DataProvider('invalidOptions')]
    public function testAnInvalidOptionIsAValueErrorForReadingAndWriting(CsvOptions $options, string $message): void
    {
        foreach ([csv_read_options(...), csv_write_options(...)] as $check) {
            try {
                $check($options);
                self::fail('the options were valid');
            } catch (\ValueError $e) {
                self::assertStringContainsString($message, $e->getMessage());
            }
        }
    }

    public function testTheOptionsForWritingAreCheckedOnlyForWriting(): void
    {
        // Spec §9.4: reading ignores them.
        foreach ([
            [new CsvOptions(lineEnding: "\t"), 'CsvOptions::$lineEnding must be "\r\n", "\n" or "\r"'],
            [new CsvOptions(encoding: 'windows-1252', bom: true), 'a BOM needs UTF-8, UTF-16 or UTF-32'],
        ] as [$options, $message]) {
            csv_read_options($options);
            try {
                csv_write_options($options);
                self::fail('the options were valid for writing');
            } catch (\ValueError $e) {
                self::assertStringStartsWith($message, $e->getMessage());
            }
        }
    }

    public function testEveryLineEndingOfTheSpecIsValid(): void
    {
        $this->expectNotToPerformAssertions();

        foreach (["\r\n", "\n", "\r"] as $lineEnding) {
            csv_write_options(new CsvOptions(lineEnding: $lineEnding));
        }
    }

    /** @return array<string, mixed> */
    private static function properties(CsvOptions $options): array
    {
        return [
            'delimiter' => $options->delimiter, 'enclosure' => $options->enclosure,
            'escape' => $options->escape, 'encoding' => $options->encoding,
            'lineEnding' => $options->lineEnding, 'sepLine' => $options->sepLine,
            'bom' => $options->bom, 'inferTypes' => $options->inferTypes,
            'decimalSeparator' => $options->decimalSeparator, 'escapeFormulas' => $options->escapeFormulas,
        ];
    }
}
