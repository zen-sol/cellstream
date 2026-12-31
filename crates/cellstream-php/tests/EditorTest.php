<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\ArrayKind;
use CellStream\Cell;
use CellStream\CsvOptions;
use CellStream\DocumentProperties;
use CellStream\Editor;
use CellStream\EditRefused;
use CellStream\Font;
use CellStream\Format;
use CellStream\InvalidFormula;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\IoFailure;
use CellStream\LimitExceeded;
use CellStream\Reader;
use CellStream\Style;
use CellStream\Writer;
use CellStream\WrongPassword;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\Attributes\RequiresPhpExtension;
use PHPUnit\Framework\TestCase;

use function CellStream\Internal\panic_in_editor;

final class EditorTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    /** @return iterable<string, array{string}> */
    public static function extensions(): iterable
    {
        yield 'xlsx' => ['xlsx'];
        yield 'ods' => ['ods'];
        yield 'xls' => ['xls'];
    }

    #[DataProvider('extensions')]
    public function testTheChangesComeBackFromTheReaderAndTheRestStays(string $extension): void
    {
        // Spec §7, §9.6: a Cell by its name, by numbers from 1 and by indexes
        // from 0; without a path save() replaces the file it opened.
        $path = self::workbook(extension: $extension);
        $editor = Editor::open($path);
        self::assertSame(['First', 'Second'], $editor->sheetNames());
        $editor->setCell('B1', 'by name');
        // A range of one Cell is that Cell, as in setStyle().
        $editor->setCell('c3:C3', 2.5);
        $editor->setCellAt(2, 1, true);
        $editor->setCellAtIndex(1, 2, null);
        $editor->selectSheet('second');
        $editor->setCell('A1', 'by the name of the Sheet');
        $editor->selectSheet(0);
        $editor->appendRow([1 => 'appended', 0 => 7]);
        $editor->save();

        $reader = Reader::open($path);
        $first = iterator_to_array($reader->sheet('First')->rows());
        self::assertSame([
            1 => ['a1', 'by name', 'c1'],
            2 => [true, 'b2'],
            3 => [null, null, 2.5],
            4 => [7, 'appended'],
        ], $first);
        self::assertSame([1 => ['by the name of the Sheet']], iterator_to_array($reader->sheet('Second')->rows()));
    }

    /** @return iterable<string, array{string}> */
    public static function zipped(): iterable
    {
        yield 'xlsx' => ['xlsx'];
        yield 'ods' => ['ods'];
    }

    #[DataProvider('zipped')]
    public function testTheSheetsAreAddedRenamedAndRemoved(string $extension): void
    {
        // Spec §7.2, §9.6 (12.8, E2): selectSheet() and addSheet() give the
        // index, and the names and indexes are the new ones at once.
        $path = self::workbook(extension: $extension);
        $editor = Editor::open($path);
        self::assertSame(1, $editor->selectSheet('second'));
        self::assertSame(0, $editor->selectSheet(0));
        self::assertSame(2, $editor->addSheet('Third', [1 => 20], 12, active: true, frozenRows: 1));
        $editor->setCell('A1', 'new');
        $editor->renameSheet('first', 'One');
        $editor->removeSheet(1);
        self::assertSame(['One', 'Third'], $editor->sheetNames());
        $editor->save();

        $reader = Reader::open($path);
        self::assertSame('Third', $reader->activeSheet()->name);
        $third = $reader->sheet('Third');
        self::assertSame(20.0, $third->columnWidths()[1]);
        self::assertSame(12.0, $third->defaultColumnWidth());
        self::assertSame([1 => ['new']], iterator_to_array($third->rows()));
        self::assertSame(1, $third->frozenRows());
        self::assertSame(['a1', 'b1', 'c1'], $reader->sheet('One')->rows()->current());
    }

    #[DataProvider('zipped')]
    public function testTheWidthsTheMergesAndThePropertiesChange(string $extension): void
    {
        // Spec §7.2, §9.6 (12.8, E2, E8, E9, E10).
        $path = self::workbook(extension: $extension);
        $editor = Editor::open($path);
        $editor->setColumnWidths([0 => 30, 2 => 15.5]);
        $editor->setColumnWidths([2 => null]);
        $editor->setDefaultColumnWidth(10);
        $editor->mergeCells('D1:E2');
        $editor->mergeCells('F1:G1');
        $editor->unmergeCells('G1');
        $editor->setProperties(new DocumentProperties(title: 'old', company: 'gone'));
        $editor->clearProperties();
        $editor->setProperties(new DocumentProperties(title: 'new', custom: ['k' => 1]));
        $editor->save();

        $reader = Reader::open($path);
        $properties = $reader->properties();
        self::assertSame(['new', null, ['k' => 1]], [$properties->title, $properties->company, $properties->custom]);
        $sheet = $reader->firstSheet();
        self::assertSame(30.0, $sheet->columnWidths()[0]);
        iterator_to_array($sheet->rows());
        self::assertSame(['D1:E2'], $sheet->mergedRanges());
    }

    public function testThePropertiesOfAnXlsChange(): void
    {
        // Spec §9.6 (E10).
        $path = self::workbook(extension: 'xls');
        $editor = Editor::open($path);
        $editor->setProperties(new DocumentProperties(title: 'old', company: 'gone'));
        $editor->clearProperties();
        $editor->setProperties(new DocumentProperties(title: '標題', custom: ['k' => 1]));
        $editor->save();

        $properties = Reader::open($path)->properties();
        self::assertSame(['標題', null, ['k' => 1]], [$properties->title, $properties->company, $properties->custom]);
    }

    public function testTheWidthsOfAnXlsChange(): void
    {
        // Spec §9.6 (E9).
        $path = self::workbook(extension: 'xls');
        $editor = Editor::open($path);
        $editor->setColumnWidths([0 => 30, 2 => 0]);
        $editor->setDefaultColumnWidth(20);
        $editor->save();

        $sheet = Reader::open($path)->firstSheet();
        self::assertSame([0 => 30.0, 1 => null, 2 => 0.0], $sheet->columnWidths());
        self::assertSame(20.0, $sheet->defaultColumnWidth());
    }

    public function testTheMergesOfAnXlsChange(): void
    {
        // Spec §9.6 (E8).
        $path = self::workbook(extension: 'xls');
        $editor = Editor::open($path);
        $editor->mergeCells('D1:E2');
        $editor->mergeCells('F1:G1');
        $editor->unmergeCells('G1');
        $editor->save();

        $sheet = Reader::open($path)->firstSheet();
        iterator_to_array($sheet->rows());
        self::assertSame(['D1:E2'], $sheet->mergedRanges());
    }

    public function testARenamedSheetOfAnOdsIsSaved(): void
    {
        $path = self::workbook(extension: 'ods');
        $editor = Editor::open($path);
        $editor->setCell('A1', new Cell(null, '=First!B1'));
        $editor->renameSheet('First', 'New one');
        $editor->save();
        foreach (Reader::open($path)->sheet('New one')->cells() as $cells) {
            self::assertSame("='New one'!B1", $cells[0]?->formula);
            break;
        }
    }

    public function testASheetIsAddedToAnXlsAndAnotherRenamed(): void
    {
        $path = self::workbook(extension: 'xls');
        $editor = Editor::open($path);
        self::assertSame(2, $editor->addSheet('Third', active: true));
        $editor->setCell('A1', 'new');
        $editor->renameSheet('Second', 'Two');
        $editor->save();

        $reader = Reader::open($path);
        self::assertSame(['First', 'Two', 'Third'], $reader->sheetNames());
        self::assertSame('Third', $reader->activeSheet()->name);
        foreach ($reader->sheet('Third')->rows() as $row) {
            self::assertSame(['new'], $row);
        }
    }

    public function testASheetIsRemovedFromAnXls(): void
    {
        $path = self::workbook(extension: 'xls');
        $editor = Editor::open($path);
        $editor->addSheet('Third');
        $editor->setCell('A1', 'new');
        $editor->removeSheet('First');
        self::assertSame(['Second', 'Third'], $editor->sheetNames());
        $editor->save();

        $reader = Reader::open($path);
        self::assertSame(['Second', 'Third'], $reader->sheetNames());
        self::assertSame('Second', $reader->activeSheet()->name);
        self::assertSame(['new'], $reader->sheet('Third')->rows()->current());
    }

    public function testSaveOnAnotherPathLeavesTheFileOpened(): void
    {
        $path = self::workbook();
        $before = file_get_contents($path);
        $copy = self::temporary('xlsx');
        $editor = Editor::open($path);
        $editor->setCell('A1', 'changed');
        $editor->save($copy);

        self::assertSame($before, file_get_contents($path));
        self::assertSame('changed', self::firstCell($copy));
    }

    public function testSaveWithoutAPathFollowsNoChangeOfDirectory(): void
    {
        // Spec §9.6 (D4): the path is made absolute when it is opened.
        $path = self::workbook();
        $directory = (string) getcwd();
        try {
            chdir(\dirname($path));
            $editor = Editor::open(basename($path));
            $editor->setCell('A1', 'changed');
            chdir($directory);
            $editor->save();
        } finally {
            chdir($directory);
        }

        self::assertSame('changed', self::firstCell($path));
    }

    public function testAStyleChangesOnlyWhatItSays(): void
    {
        // Spec §9.6: of setStyle, of a Cell and of a Cell of appendRow;
        // clearStyle takes the default one.
        $path = self::workbook(new Style(font: new Font(italic: true), numberFormat: '0.00'));
        $bold = new Style(font: new Font(bold: true));
        $editor = Editor::open($path);
        $editor->setStyle('A1:B1', $bold);
        $editor->clearStyle('B1:C1');
        $editor->setCell('A2', new Cell('styled', style: $bold));
        $editor->appendRow([new Cell(null, style: $bold)]);
        $editor->save();

        $rows = [];
        foreach (Reader::open($path)->firstSheet()->cells() as $row => $cells) {
            foreach ($cells as $cell) {
                $style = $cell?->style;
                $rows[$row][] = [$style?->font?->bold, $style?->font?->italic, $style?->numberFormat];
            }
        }
        self::assertSame([true, true, '0.00'], $rows[1][0]);
        self::assertSame([null, null, null], $rows[1][1]);
        self::assertSame([null, null, null], $rows[1][2]);
        self::assertSame([true, true, '0.00'], $rows[2][0]);
        self::assertSame([null, true, '0.00'], $rows[2][1]);
        self::assertSame([[true, null, null]], $rows[3]);
    }

    public function testACellTakesAFormulaAndAnArrayFormula(): void
    {
        $path = self::workbook();
        $editor = Editor::open($path);
        $editor->setCell('E1', new Cell(3, '=1+2'));
        $editor->setCell('F1', new Cell(1, '=SORT(A1:A2)', arrayKind: ArrayKind::Dynamic, arrayRange: 'F1:F2'));
        $editor->save();

        foreach (Reader::open($path)->firstSheet()->cells() as $cells) {
            self::assertSame([3, '=1+2'], [$cells[4]?->value, $cells[4]?->formula]);
            self::assertSame(['=SORT(A1:A2)', ArrayKind::Dynamic, 'F1:F2'], [$cells[5]?->formula, $cells[5]?->arrayKind, $cells[5]?->arrayRange]);
            break;
        }
    }

    /** @return iterable<string, array{\Closure(Editor): mixed, class-string<\Throwable>, string}> */
    public static function rejectedChanges(): iterable
    {
        // Spec §7.2 (12.0c, D21).
        yield 'a range' => [static fn(Editor $e) => $e->setCell('A1:B2', 1), \ValueError::class, '$cell must be one Cell, such as B5, not the range "A1:B2"'];
        yield 'two rows' => [static fn(Editor $e) => $e->setCell('A1:A2', 1), \ValueError::class, '$cell must be one Cell'];
        yield 'two columns' => [static fn(Editor $e) => $e->setCell('A1:B1', 1), \ValueError::class, '$cell must be one Cell'];
        yield 'not A1' => [static fn(Editor $e) => $e->setCell('$A$1', 1), \ValueError::class, 'is not a range in A1 notation'];
        yield 'not UTF-8' => [static fn(Editor $e) => $e->setCell("\xff", 1), \ValueError::class, 'is not a range in A1 notation'];
        yield 'a row of the name past the API' => [static fn(Editor $e) => $e->setCell('A4294967297', 1), LimitExceeded::class, 'past row 4,294,967,296'];
        yield 'a row of the name past the grid' => [static fn(Editor $e) => $e->setCell('A1048577', 1), LimitExceeded::class, 'row beyond the 1,048,576 rows of xlsx'];
        yield 'row 0' => [static fn(Editor $e) => $e->setCellAt(0, 1, 1), \ValueError::class, '$row: 0 is below 1'];
        yield 'column 0' => [static fn(Editor $e) => $e->setCellAt(1, 0, 1), \ValueError::class, '$column: 0 is below 1'];
        yield 'the least row' => [static fn(Editor $e) => $e->setCellAt(PHP_INT_MIN, 1, 1), \ValueError::class, 'is below 1'];
        yield 'a row past the grid' => [static fn(Editor $e) => $e->setCellAt(1048577, 1, 1), LimitExceeded::class, 'row beyond the 1,048,576 rows of xlsx'];
        yield 'a column past the grid' => [static fn(Editor $e) => $e->setCellAt(1, 16385, 1), LimitExceeded::class, 'column beyond the 16,384 columns of xlsx'];
        yield 'a row past the API' => [static fn(Editor $e) => $e->setCellAt(4294967297, 1, 1), LimitExceeded::class, '$row: 4294967297 is past the last of the API'];
        yield 'a column past the API' => [static fn(Editor $e) => $e->setCellAt(1, 65537, 1), LimitExceeded::class, '$column: 65537 is past the last of the API'];
        yield 'row index -1' => [static fn(Editor $e) => $e->setCellAtIndex(-1, 0, 1), \ValueError::class, '$rowIndex: -1 is below 0'];
        yield 'column index -1' => [static fn(Editor $e) => $e->setCellAtIndex(0, -1, 1), \ValueError::class, '$columnIndex: -1 is below 0'];
        yield 'a row index past the grid' => [static fn(Editor $e) => $e->setCellAtIndex(1048576, 0, 1), LimitExceeded::class, 'row beyond the 1,048,576 rows of xlsx'];
        yield 'a column index past the API' => [static fn(Editor $e) => $e->setCellAtIndex(0, 65536, 1), LimitExceeded::class, '$columnIndex: 65536 is past the last of the API'];
        yield 'an array' => [static fn(Editor $e) => $e->setCell('A1', []), \TypeError::class, 'a value to write has a type §7.1 does not map'];
        yield 'an array range without a kind' => [static fn(Editor $e) => $e->setCell('A1', new Cell(1, '=1', arrayRange: 'A1:A2')), InvalidUsage::class, ''];
        yield 'a range of setStyle' => [static fn(Editor $e) => $e->setStyle('B1:A1', new Style()), \ValueError::class, 'the first Cell of "B1:A1" is after the last one'];
        yield 'a range of clearStyle' => [static fn(Editor $e) => $e->clearStyle('A'), \ValueError::class, 'is not a range in A1 notation'];
        /** @phpstan-ignore argument.type */
        yield 'a string key' => [static fn(Editor $e) => $e->appendRow(['a' => 1]), \TypeError::class, 'the key "a" of $values is not an int'];
        yield 'a negative key' => [static fn(Editor $e) => $e->appendRow([-1 => 1]), \ValueError::class, 'the key -1 of $values is negative'];
        yield 'an array range of appendRow' => [static fn(Editor $e) => $e->appendRow([new Cell(1, '=1', arrayKind: ArrayKind::Classic, arrayRange: 'A1:A2')]), InvalidUsage::class, 'an added row takes an array Formula without a range'];
        yield 'a name of addSheet that is not UTF-8' => [static fn(Editor $e) => $e->addSheet("\xff"), InvalidValue::class, 'the name of a Sheet is not UTF-8'];
        yield 'a name taken' => [static fn(Editor $e) => $e->renameSheet(0, 'Second'), InvalidValue::class, ''];
        yield 'a new name that is not UTF-8' => [static fn(Editor $e) => $e->renameSheet(0, "\xff"), InvalidValue::class, 'the name of a Sheet is not UTF-8'];
        yield 'renaming no Sheet' => [static fn(Editor $e) => $e->renameSheet(-1, 'x'), InvalidUsage::class, 'the Workbook has no Sheet at index -1'];
        yield 'removing no Sheet' => [static fn(Editor $e) => $e->removeSheet('Third'), InvalidUsage::class, ''];
        /** @phpstan-ignore argument.type */
        yield 'a width of addSheet that is null' => [static fn(Editor $e) => $e->addSheet('x', [0 => null]), \TypeError::class, 'the value of the key 0 of $columnWidths is not an int or a float'];
        /** @phpstan-ignore argument.type */
        yield 'a width that is a string' => [static fn(Editor $e) => $e->setColumnWidths([0 => 'x']), \TypeError::class, 'the value of the key 0 of $columnWidths is not an int, a float or null'];
        yield 'a negative column of a width' => [static fn(Editor $e) => $e->setColumnWidths([-1 => 1]), \ValueError::class, 'the key -1 of $columnWidths is negative'];
        yield 'a merge of one Cell' => [static fn(Editor $e) => $e->mergeCells('A1'), LimitExceeded::class, ''];
        yield 'a range of unmergeCells' => [static fn(Editor $e) => $e->unmergeCells('A'), \ValueError::class, 'is not a range in A1 notation'];
        yield 'no such Sheet' => [static fn(Editor $e) => $e->selectSheet('Third'), InvalidUsage::class, ''];
        yield 'a negative Sheet' => [static fn(Editor $e) => $e->selectSheet(-1), InvalidUsage::class, 'the Workbook has no Sheet at index -1'];
    }

    /**
     * @param \Closure(Editor): mixed $change
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('rejectedChanges')]
    public function testARejectedChangeHasNoEffectAndTheEditorGoesOn(\Closure $change, string $class, string $message): void
    {
        $path = self::workbook();
        $before = iterator_to_array(Reader::open($path)->firstSheet()->rows());
        $editor = Editor::open($path);
        try {
            $change($editor);
            self::fail('no exception');
        } catch (\Throwable $error) {
            self::assertSame($class, $error::class, $error->getMessage());
            self::assertStringContainsString($message, $error->getMessage());
        }
        // Not a change to save either: this would warn (failOnWarning). The
        // trace of the exception holds the Editor too.
        unset($editor, $error);

        $editor = Editor::open($path);
        try {
            $change($editor);
        } catch (\Throwable) {
        }
        $editor->setCell('D9', 'after');
        $editor->save();
        $rows = iterator_to_array(Reader::open($path)->firstSheet()->rows());
        self::assertSame($before + [9 => [null, null, null, 'after']], $rows);
    }

    /** @return iterable<string, array{\Closure(Editor): void, class-string<\Throwable>, ?int, ?int}> */
    public static function refusedValues(): iterable
    {
        yield 'by name' => [static fn(Editor $e) => $e->setCell('B5', "\xff"), InvalidValue::class, 5, 2];
        yield 'by numbers' => [static fn(Editor $e) => $e->setCellAt(5, 2, 2 ** 53 + 1), InvalidValue::class, 5, 2];
        yield 'of the Core' => [static fn(Editor $e) => $e->setCell('B5', NAN), InvalidValue::class, 5, 2];
        yield 'a Formula' => [static fn(Editor $e) => $e->setCell('B5', new Cell(null, '=1+')), InvalidFormula::class, 5, 2];
        yield 'the Style of a Cell' => [static fn(Editor $e) => $e->setCell('B5', new Cell(1, style: new Style(fill: 'red'))), InvalidValue::class, 5, 2];
        yield 'setStyle' => [static fn(Editor $e) => $e->setStyle('B5', new Style(fill: 'red')), InvalidValue::class, null, null];
        // Only save() knows the row (§9.6).
        yield 'appendRow' => [static fn(Editor $e) => $e->appendRow([1 => "\xff"]), InvalidValue::class, null, 2];
        yield 'appendRow, the Core' => [static fn(Editor $e) => $e->appendRow([1 => INF]), InvalidValue::class, null, 2];
    }

    public function testARefusedValueOfAnOdsSaysItsSheet(): void
    {
        $editor = Editor::open(self::workbook(extension: 'ods'));
        $editor->selectSheet(1);
        try {
            $editor->setCell('B5', "\xff");
            self::fail('no exception');
        } catch (InvalidValue $error) {
            self::assertSame(['Second', 5, 2], [$error->getSheet(), $error->getRow(), $error->getColumn()]);
        }
    }

    /**
     * @param \Closure(Editor): void $change
     * @param class-string<\Throwable> $class
     */
    #[DataProvider('refusedValues')]
    public function testARefusedValueSaysItsSheetAndWhatIsKnownOfItsCell(\Closure $change, string $class, ?int $row, ?int $column): void
    {
        $editor = Editor::open(self::workbook());
        $editor->selectSheet(1);
        try {
            $change($editor);
            self::fail('no exception');
        } catch (InvalidValue $error) {
            self::assertSame([$class, 'Second', $row, $column], [$error::class, $error->getSheet(), $error->getRow(), $error->getColumn()]);
        }
    }

    #[DataProvider('extensions')]
    public function testARefusedChangeIsAnErrorOfSaveThatLeavesTheFile(string $extension): void
    {
        // Spec §9.6, §8.5: save() closes the Editor also when it fails.
        $path = self::workbook(merge: true, extension: $extension);
        $before = file_get_contents($path);
        $editor = Editor::open($path);
        $editor->setCell('B1', 'covered');
        try {
            $editor->save();
            self::fail('no exception');
        } catch (EditRefused $refused) {
            self::assertSame(['First', 1, 2], [$refused->getSheet(), $refused->getRow(), $refused->getColumn()]);
        }
        self::assertSame($before, file_get_contents($path));
        foreach (self::calls($editor) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the object is unusable after an earlier error', $e->getMessage());
                self::assertInstanceOf(EditRefused::class, $e->getPrevious());
            }
        }
    }

    public function testAfterSaveEveryMethodIsAnInvalidUsage(): void
    {
        // Spec §7.2 (12.0c, D21): a second save() too, even with arguments
        // that would be rejected.
        $editor = Editor::open(self::workbook());
        $editor->save();
        foreach (self::calls($editor) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame('the Editor is closed', $e->getMessage());
            }
        }
    }

    /** @return list<\Closure(): mixed> */
    private static function calls(Editor $editor): array
    {
        return [
            static fn() => $editor->sheetNames(),
            static fn() => $editor->selectSheet(0),
            static fn() => $editor->selectSheet(-1),
            static fn() => $editor->setCell('A1', 1),
            static fn() => $editor->setCell('not A1', []),
            static fn() => $editor->setCellAt(0, 0, 1),
            static fn() => $editor->setCellAtIndex(-1, 0, 1),
            static fn() => $editor->setStyle('not A1', new Style()),
            static fn() => $editor->clearStyle('A1'),
            static fn() => $editor->appendRow([-1 => 1]),
            /** @phpstan-ignore argument.type */
            static fn() => $editor->addSheet("\xff", [-1 => null]),
            static fn() => $editor->renameSheet(-1, "\xff"),
            static fn() => $editor->removeSheet(-1),
            /** @phpstan-ignore argument.type */
            static fn() => $editor->setColumnWidths([-1 => 'x']),
            static fn() => $editor->setDefaultColumnWidth(null),
            static fn() => $editor->mergeCells('not A1'),
            static fn() => $editor->unmergeCells('not A1'),
            static fn() => $editor->setProperties(new DocumentProperties(title: "\xff")),
            static fn() => $editor->clearProperties(),
            static fn() => $editor->save(),
            static fn() => $editor->save(password: 'a', removePassword: true),
        ];
    }

    #[Group('test-hooks')]
    public function testAPanicPoisonsTheEditor(): void
    {
        // Spec §7.3, §8.2: without the warning (failOnWarning) of a destroyed one.
        $editor = Editor::open(self::workbook());
        $editor->setCell('A1', 1);
        try {
            panic_in_editor($editor);
            self::fail('no panic');
        } catch (\Error $panic) {
            self::assertStringStartsWith('Rust panic: ', $panic->getMessage());
        }
        foreach (self::calls($editor) as $call) {
            try {
                $call();
                self::fail('no exception');
            } catch (InvalidUsage $e) {
                self::assertSame($panic->getMessage(), $e->getPrevious()?->getMessage());
            }
        }
    }

    public function testAnEditorDestroyedWithChangesNotSavedWarns(): void
    {
        // Spec §7.2 (12.0c, D21): also with exit(); one without changes, or
        // saved, is silent, and the file stays as it was.
        $path = self::workbook();
        $before = file_get_contents($path);
        $copy = self::temporary('xlsx');

        $output = self::php(<<<PHP
            \$unchanged = CellStream\\Editor::open('$path');
            \$unchanged->selectSheet('Second');
            \$saved = CellStream\\Editor::open('$path');
            \$saved->setCell('A1', 1);
            \$saved->save('$copy');
            \$changed = CellStream\\Editor::open('$path');
            \$changed->clearStyle('A1');
            exit();
            PHP);

        self::assertSame(1, substr_count($output, 'Warning'), $output);
        self::assertStringContainsString(
            'CellStream\Editor::__destruct(): the Editor was destroyed without save(): its changes are discarded',
            $output,
        );
        self::assertSame($before, file_get_contents($path));
    }

    #[RequiresPhpExtension('pcntl')]
    public function testTheChildOfAForkIsSilentAndTheParentKeepsItsRows(): void
    {
        // As the Writer (§7.2, #845): the changes stay with the parent.
        $path = self::workbook();
        $output = self::php(<<<PHP
            \$editor = CellStream\\Editor::open('$path');
            \$editor->appendRow(['one']);
            if (pcntl_fork() === 0) {
                exit(0);
            }
            pcntl_wait(\$status);
            \$editor->appendRow(['two']);
            \$editor->save();
            PHP);

        self::assertSame('', $output);
        $rows = iterator_to_array(Reader::open($path)->firstSheet()->rows());
        self::assertSame([3 => ['one'], 4 => ['two']], array_slice($rows, 2, preserve_keys: true));
    }

    public function testAnEditorComesOnlyFromOpen(): void
    {
        $this->expectExceptionMessage('You cannot instantiate this class from PHP.');
        new Editor();
    }

    #[DataProvider('extensions')]
    public function testAUrlIsOpenedAndSavedThroughTheStreamsOfPhp(string $extension): void
    {
        // Spec §7.2 (12.0c, D21): save('php://output') sends the file.
        $data = 'data://application/octet-stream;base64,' . base64_encode((string) file_get_contents(self::workbook(extension: $extension)));
        $editor = Editor::open($data);
        $editor->setCell('A1', 'changed');
        ob_start();
        $editor->save('php://output');
        $saved = self::temporary($extension);
        file_put_contents($saved, ob_get_clean());

        self::assertSame('changed', self::firstCell($saved));
    }

    public function testAPipeIsOpenedThroughATemporaryFile(): void
    {
        $saved = self::temporary('xlsx');
        self::php(<<<PHP
            \$editor = CellStream\\Editor::open('php://stdin');
            \$editor->setCell('A1', 'changed');
            \$editor->save('$saved');
            PHP, [], (string) file_get_contents(self::workbook()));

        self::assertSame('changed', self::firstCell($saved));
    }

    public function testSaveWithoutAPathAfterAUrlIsAnInvalidUsage(): void
    {
        // Spec §7.2 (12.0c, D21), and §9.6: the Editor is closed.
        $editor = Editor::open('php://filter//resource=' . self::workbook());
        $editor->setCell('A1', 1);
        try {
            $editor->save();
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertSame('the Editor was opened from a URL: save() needs a $path', $e->getMessage());
        }
        $this->expectException(InvalidUsage::class);
        $this->expectExceptionMessage('the Editor is closed');
        $editor->sheetNames();
    }

    public function testAUrlOfTheFileOpenedIsNotEmptiedBeforeItIsRead(): void
    {
        // Spec §9.6: opening the destination truncates it, so it comes last.
        $path = self::workbook();
        $url = "php://filter//resource=$path";
        $editor = Editor::open($url);
        $editor->setCell('A1', 'changed');
        $editor->save($url);
        self::assertSame('changed', self::firstCell($path));

        $path = self::workbook(merge: true);
        $before = file_get_contents($path);
        $editor = Editor::open($path);
        $editor->setCell('B1', 'covered');
        try {
            $editor->save("php://filter//resource=$path");
            self::fail('no exception');
        } catch (EditRefused) {
        }
        self::assertSame($before, file_get_contents($path));
    }

    /** @return iterable<string, array{string}> */
    public static function prefixes(): iterable
    {
        yield 'a path' => [''];
        yield 'a URL' => ['php://filter//resource='];
    }

    #[DataProvider('prefixes')]
    public function testAnExtensionOfAnotherFileIsAnInvalidUsageBeforeTheDestination(string $prefix): void
    {
        // Spec §9.6 (12.0c, D4).
        $destination = self::temporary('xlsm');
        file_put_contents($destination, 'before');
        $editor = Editor::open(self::workbook());
        try {
            $editor->save($prefix . $destination);
            self::fail('no exception');
        } catch (InvalidUsage $e) {
            self::assertStringContainsString('says another file than the xlsx Workbook being saved', $e->getMessage());
        }
        self::assertSame('before', file_get_contents($destination));
    }

    public function testSaveClosesTheStreamOfPhpAndReportsItsError(): void
    {
        // As close() of the Writer (§7.2, #460).
        $file = self::temporary('b64');
        Editor::open(self::workbook())->save("php://filter/write=convert.base64-encode/resource=$file");
        $xlsx = base64_decode((string) file_get_contents($file), true);
        self::assertStringStartsWith("PK\x03\x04", (string) $xlsx);

        stream_wrapper_register('unflushable', UnflushableStream::class);
        try {
            $this->expectException(IoFailure::class);
            $this->expectExceptionMessage('cannot close the PHP stream');
            Editor::open(self::workbook())->save('unflushable://a');
        } finally {
            stream_wrapper_unregister('unflushable');
        }
    }

    public function testAnEncryptedXlsIsSavedOnlyInClear(): void
    {
        // Spec §9.6: cellstream writes no encrypted xls.
        $fixture = __DIR__ . '/../../cellstream/tests/files/excel/protection-encrypted.xls';
        $path = self::temporary('xls');
        $clear = self::temporary('xls');
        self::assertTrue(copy($fixture, $path));
        $editor = Editor::open($path, password: 'cellstream');
        $editor->setCell('A1', 'changed');
        $editor->save($clear, removePassword: true);
        self::assertSame('changed', self::firstCell($clear));

        try {
            Editor::open($path, password: 'cellstream')->save();
            self::fail('an xls was saved with its password');
        } catch (InvalidUsage $e) {
            self::assertStringContainsString('xls', $e->getMessage());
        }
        self::assertSame(file_get_contents($fixture), file_get_contents($path));
    }

    /** @return iterable<string, array{string}> The formats written with a password. */
    public static function encrypting(): iterable
    {
        yield 'xlsx' => ['xlsx'];
        yield 'ods' => ['ods'];
    }

    #[DataProvider('encrypting')]
    public function testSaveKeepsChangesAndRemovesThePassword(string $extension): void
    {
        // Spec §9.6 (12.0c, D7).
        $path = self::workbook(password: 'one', extension: $extension);
        $two = self::temporary($extension);
        $clear = self::temporary($extension);
        $editor = Editor::open($path, password: 'one');
        $editor->setCell('A1', 'changed');
        $editor->save();
        self::assertSame('changed', self::firstCell($path, 'one'));

        Editor::open($path, password: 'one')->save($two, password: 'two');
        self::assertSame('changed', self::firstCell($two, 'two'));

        Editor::open($path, password: 'one')->save($clear, removePassword: true);
        self::assertSame('changed', self::firstCell($clear));

        $this->expectException(WrongPassword::class);
        Editor::open($path, password: 'two');
    }

    /** @return iterable<string, array{string, bool, class-string<\Throwable>, string}> */
    public static function wrongPasswords(): iterable
    {
        yield 'with removePassword' => ['secret', true, \ValueError::class, '$password and $removePassword exclude each other'];
        yield 'empty' => ['', false, \ValueError::class, 'empty'];
        yield 'too long' => [str_repeat('a', 256), false, LimitExceeded::class, '255'];
        yield 'not UTF-8' => ["\xff", false, InvalidValue::class, '$password is not UTF-8'];
    }

    /** @param class-string<\Throwable> $class */
    #[DataProvider('wrongPasswords')]
    public function testAWrongPasswordOfSaveLeavesTheFileAndClosesTheEditor(string $password, bool $remove, string $class, string $message): void
    {
        $path = self::workbook();
        $before = file_get_contents($path);
        $editor = Editor::open($path);
        $editor->setCell('A1', 1);
        try {
            $editor->save(password: $password, removePassword: $remove);
            self::fail('no exception');
        } catch (\Throwable $error) {
            self::assertSame($class, $error::class, $error->getMessage());
            self::assertStringContainsString($message, $error->getMessage());
            self::assertStringNotContainsString('secret', $error->getMessage());
        }
        self::assertSame($before, file_get_contents($path));
        $this->expectException(InvalidUsage::class);
        $editor->save();
    }

    public function testThePasswordsNeverShowInATrace(): void
    {
        foreach (['open', 'save'] as $method) {
            $parameters = array_column(
                array_map(static fn(\ReflectionParameter $p): array => [$p->getName(), $p], (new \ReflectionMethod(Editor::class, $method))->getParameters()),
                1,
                0,
            );
            self::assertCount(1, $parameters['password']->getAttributes(\SensitiveParameter::class), $method);
        }
    }

    public function testTheOptionsOfOpenAreChecked(): void
    {
        // Spec §7.2: as those of Reader::open.
        $path = self::workbook();
        foreach ([
            [static fn() => Editor::open($path, memoryBudget: 1), \ValueError::class],
            [static fn() => Editor::open($path, csv: new CsvOptions(delimiter: 'ab')), \ValueError::class],
            [static fn() => Editor::open($path, format: Format::Ods), InvalidUsage::class],
            [static fn() => Editor::open("$path\0"), \ValueError::class],
            [static fn() => Editor::open("$path.missing"), IoFailure::class],
        ] as [$open, $class]) {
            try {
                $open();
                self::fail('no exception');
            } catch (\Throwable $error) {
                self::assertSame($class, $error::class, $error->getMessage());
            }
        }
    }

    public function testACsvKeepsItsBytesButForTheChangedFields(): void
    {
        // Spec §9.6 (D27): csv is declared, and only what changes is written.
        $path = self::temporary('csv');
        file_put_contents($path, "\"a\";b\r\n1;\"2\"\r\n");
        $editor = Editor::open($path, format: Format::Csv, csv: new CsvOptions(delimiter: ';'));
        self::assertSame(['Sheet1'], $editor->sheetNames());
        $editor->setStyle('A1', new Style(font: new Font(bold: true)));
        $editor->setCell('B2', 3.5);
        $editor->appendRow(['c;d', null, new \DateTimeImmutable('2026-12-30')]);
        $editor->save();

        self::assertSame("\"a\";b\r\n1;3.5\r\n\"c;d\";;2026-12-30 00:00:00\r\n", file_get_contents($path));

        $this->expectException(\ValueError::class);
        Editor::open($path, format: Format::Csv)->save(password: 'secret');
    }

    public function testACsvDiscardsWhatItDoesNotHave(): void
    {
        // Spec §9.6 (E11).
        $path = self::temporary('csv');
        file_put_contents($path, "a,b\r\n");
        $editor = Editor::open($path, format: Format::Csv);
        $editor->renameSheet('Sheet1', 'two');
        $editor->setColumnWidths([0 => 20.0]);
        $editor->setDefaultColumnWidth(12.0);
        $editor->mergeCells('A1:B1');
        $editor->unmergeCells('A1');
        $editor->setProperties(new DocumentProperties(title: 'title'));
        $editor->clearProperties();
        self::assertSame(['Sheet1'], $editor->sheetNames());
        foreach ([fn() => $editor->addSheet('two'), fn() => $editor->removeSheet(0)] as $change) {
            try {
                $change();
                self::fail('a csv has one Sheet');
            } catch (InvalidUsage) {
            }
        }
        $editor->save();

        self::assertSame("a,b\r\n", file_get_contents($path));
    }

    public function testSaveStaysInOpenBasedir(): void
    {
        // Spec §7.2 (Q5), also for a file opened before the limit.
        $path = self::workbook();
        $before = file_get_contents($path);
        $allowed = self::emptyDirectory();
        $output = self::php(<<<PHP
            foreach ([null, '$path'] as \$to) {
                \$editors[] = [CellStream\\Editor::open('$path'), \$to];
            }
            ini_set('open_basedir', '$allowed');
            foreach (\$editors as [\$editor, \$to]) {
                \$editor->setCell('A1', 1);
                try {
                    \$editor->save(\$to);
                } catch (CellStream\\IoFailure \$e) {
                    echo "refused: {\$e->getMessage()}\\n";
                }
            }
            PHP);
        rmdir($allowed);

        self::assertSame(2, substr_count($output, 'refused: '), $output);
        self::assertStringContainsString('is outside open_basedir', $output);
        self::assertSame($before, file_get_contents($path));
    }

    /**
     * A Workbook of `$extension` with the Sheets First, with `$style` on its Cells and `A1:B1`
     * merged with `$merge`, and Second, empty.
     */
    private static function workbook(?Style $style = null, bool $merge = false, ?string $password = null, string $extension = 'xlsx'): string
    {
        $path = self::temporary($extension);
        $writer = Writer::create($path, password: $password);
        $sheet = $writer->addSheet('First');
        if ($merge) {
            $sheet->mergeCells('A1:B1');
        }
        $sheet->addRow($merge ? ['a1'] : ['a1', 'b1', 'c1'], $style);
        $sheet->addRow(['a2', 'b2', 'c2'], $style);
        $writer->addSheet('Second');
        $writer->close();

        return $path;
    }

    private static function firstCell(string $path, ?string $password = null): mixed
    {
        foreach (Reader::open($path, password: $password)->firstSheet()->rows() as $row) {
            return $row[0];
        }

        return null;
    }
}
