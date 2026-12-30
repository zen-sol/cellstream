<?php

// The PHP API of cellstream (spec §7), written by hand: docblocks in English,
// generics for PHPStan, final classes. `cargo xtask stub --check` compares its
// shape with the stub `cargo php stubs` generates from the extension (§14), so
// a class or a function enters here with the code that implements it.

namespace CellStream;

/**
 * The bytes of native memory cellstream holds now, in the whole process: what
 * the extension allocates outside the memory of PHP, so `memory_limit` and
 * `memory_get_usage()` do not see it.
 */
function memory_usage(): int {}

/**
 * The most bytes of native memory cellstream has held since the process
 * loaded the extension.
 */
function memory_peak_usage(): int {}

/**
 * Converts the Workbook at `$from` to a new file at `$to`, in the File Format
 * of its extension or of `$toFormat`, one row at a time in constant memory.
 *
 * It copies the worksheets with their visibility, values with the runs of
 * their Rich Texts, Formulas, Styles, column widths, merged ranges, frozen
 * rows and columns and page orientation (on A4), which one is active (the
 * first visible one, if that is hidden or not copied), the Normal font and the
 * Document Properties. **Images, charts, comments, macros,
 * pivot tables, data validations, conditional formats, tables and defined
 * names are always lost**, because cellstream does not read them: the report counts them. What
 * `$to` cannot hold is left out and listed in the report too: a Formula leaves
 * its value, an Error Value becomes `#VALUE!`. Any other value `$to` cannot
 * hold is an exception, never changed. As with `Writer::create()`, `$to` never
 * holds a partial file, and an existing one stays as it was if anything fails.
 *
 *     $report = convert('report.xls', 'report.xlsx');
 *     foreach ($report->losses as $losses) {
 *         echo "{$losses->reason->name}: {$losses->count}\n";
 *     }
 *
 * @param string $from a filesystem path or `file://`; another URL is a `\ValueError`
 * @param string $to a filesystem path or `file://`, not the same file as `$from`; another URL is a
 *     `\ValueError`: to send the file, convert to a temporary one and use `readfile()`
 * @param ?Format $fromFormat `null` takes it from the content, or csv for a `.csv` that is no other
 *     File Format
 * @param ?Format $toFormat `null` takes it from the extension of `$to`
 * @param bool $strict throws the first loss instead of listing it, but for the unread contents,
 *     and implies `StyleFidelity::Strict`
 * @param bool $valuesOnly writes the Cached Results in place of the Formulas, which is no loss
 * @param string|int|null $csvSheet the Sheet a csv takes, by name or 0-based index; `null` is the
 *     first visible worksheet; ignored for the other File Formats
 * @param ?int $memoryBudget in bytes, at least 1 MiB, for the reading, for the writing and for the
 *     report of the losses, with what else the conversion holds, each; `null` takes
 *     `cellstream.memory_budget`
 * @param ?string $tempDir `null` takes `cellstream.temp_dir`, or `sys_get_temp_dir()` when empty
 * @param bool $rawDates converts the dates of xlsx and xls to their serial numbers
 * @param StyleFidelity $styleFidelity with `Strict`, a Style `$to` cannot hold is an exception
 * @param ?DocumentProperties $properties each one that is not `null` replaces that of `$from`
 * @param ?CsvOptions $fromCsv ignored if `$from` is not a csv, but checked
 * @param ?CsvOptions $toCsv ignored if `$to` is not a csv, but checked
 * @param int $compression as in `Writer::create()`
 * @param ?string $normalFont as in `Writer::create()`; `null` keeps the name of that of `$from`
 * @param ?float $normalFontSize as in `Writer::create()`; `null` keeps the size of that of `$from`
 * @param ?string $fromPassword the password of `$from`, as in `Reader::open()`
 * @param ?string $toPassword encrypts `$to`, as in `Writer::create()`; a `$from` with a password
 *     needs it, or `$removePassword`
 * @param bool $removePassword writes the content of a `$from` with a password to a `$to` without
 *     one, which anyone can read; a csv and an xls always need it, since they hold none. It changes
 *     nothing for a `$from` without a password, and with `$toPassword` it is a `\ValueError`
 * @throws \ValueError for an invalid option, or without `$toFormat` an extension that names none
 * @throws Exception an `InvalidUsage` for the same file twice, a `$csvSheet` that is not there, a
 *     Workbook without worksheets or a `$from` with a password and neither `$toPassword` nor
 *     `$removePassword`; an `InvalidValue` or a `LimitExceeded` for a value, a Sheet
 *     name, a row or a column that `$to` cannot hold, and with `$strict` for the first loss;
 *     those of `Reader::open()` and `Writer::create()`
 */
function convert(
    string $from,
    string $to,
    ?Format $fromFormat = null,
    ?Format $toFormat = null,
    bool $strict = false,
    bool $valuesOnly = false,
    mixed $csvSheet = null,
    ?int $memoryBudget = null,
    ?string $tempDir = null,
    bool $rawDates = false,
    StyleFidelity $styleFidelity = StyleFidelity::Approximate,
    ?DocumentProperties $properties = null,
    ?CsvOptions $fromCsv = null,
    ?CsvOptions $toCsv = null,
    int $compression = 5,
    ?string $normalFont = null,
    ?float $normalFontSize = null,
    #[\SensitiveParameter]
    ?string $fromPassword = null,
    #[\SensitiveParameter]
    ?string $toPassword = null,
    bool $removePassword = false,
): ConversionReport {}

/** A File Format, backed by its file extension. */
enum Format: string
{
    case Csv = 'csv';
    case Xls = 'xls';
    case Xlsx = 'xlsx';
    case Ods = 'ods';
}

/** Whether a Sheet shows in the tabs; a very hidden one only comes back through a macro. */
enum SheetVisibility
{
    case Visible;
    case Hidden;
    case VeryHidden;
}

/** How the pages of a Sheet are printed: taller than wide, or wider than tall. */
enum PageOrientation
{
    case Portrait;
    case Landscape;
}

/** What a Sheet is: only a Worksheet has rows, and ods and csv give only Worksheets. */
enum SheetKind
{
    case Worksheet;
    case Chartsheet;
    case DialogSheet;
    case MacroSheet;
    case VbModule;
}

/**
 * A kind of content that cellstream does not read, from
 * `Reader::unreadContents()`. Shapes, buttons and other controls, embedded
 * documents, filters and print settings are not read either, but have no case.
 */
enum UnreadContent
{
    /** An image, each time it shows: over the Cells, in a Cell or, in xlsx and xls, as the background of a Sheet. */
    case Image;

    /** A chart, on a worksheet or as a Sheet of its own. */
    case Chart;

    /** A Cell with a comment, or note; one with replies counts once. */
    case Comment;

    /** The macros of the Workbook, in VBA or in macro sheets, always 1. */
    case Macro;
    case PivotTable;

    /** A rule of data validation. */
    case DataValidation;

    /** A rule of conditional formatting. */
    case ConditionalFormat;

    /** A table; in ods a named database range. */
    case Table;

    /** A defined name, but for the hidden ones and those of the filters and of the print settings. */
    case DefinedName;
}

/** What a conversion or an export can lose: the reason of `Losses`. */
enum LossReason
{
    /**
     * A Formula `$to` cannot hold, that cannot be read, or that has a defined
     * name, calls an unknown one or cites a Sheet left out: the Cell keeps its
     * value. In an export, one that cannot be read or that the format has no
     * place for.
     */
    case Formula;

    /**
     * An Error Value `$to` cannot store, such as `#CALC!`: it becomes
     * `#VALUE!`. In an export every one, which becomes `null`.
     */
    case ErrorValue;

    /**
     * A Style `$to` refuses, counted once at the first Cell that has it: it
     * loses its number format or, if that is not enough, everything. Also the
     * Normal font, which has no position. And the runs of a `RichText` with a
     * Font `$to` refuses, counted at each such Cell: it keeps the text alone.
     */
    case Style;

    /** A merged range `$to` refuses: the Cells stay apart. */
    case MergedRange;

    /** The Document Properties of `$from`, which cannot be read or which `$to` refuses. */
    case DocumentProperties;

    /** A Sheet left out: not a worksheet, or one that a csv has no room for. */
    case Sheet;

    /** The visibility of a Sheet: the first one is shown if none would be, and in ods a very hidden one is hidden. */
    case Visibility;

    /**
     * Only in an export: a character that XML or the database cannot hold, or a
     * U+FEFF at the start of a TSV. The value that has it becomes `null`; in
     * the name of a Sheet or of a field it becomes U+FFFD.
     */
    case Character;
}

/** The database that reads the file of `Export::sql()`, as each one has its rules for the quotes. */
enum Database
{
    /** MySQL, and also MariaDB. */
    case MySql;
    case PostgreSql;

    /** SQLite, from the version 3.23. */
    case Sqlite;
}

/**
 * How an array Formula fills its Cells: a dynamic one spills over as many
 * Cells as its result needs, and only xlsx has them (xls and ods write it as
 * a classic one over its range, so without a range only the first value of its
 * result shows); a classic one, entered with Ctrl+Shift+Enter, fills its range
 * and no other Cell.
 */
enum ArrayKind
{
    case Dynamic;
    case Classic;
}

/** Why the text of a Formula cannot be written: the reason of an `InvalidFormula`. */
enum FormulaErrorReason
{
    /** The text is outside the syntax of Formulas. */
    case Syntax;
    /** The target File Format does not have the function. */
    case UnavailableFunction;
    /** The function does not take this number of arguments. */
    case ArgumentCount;
    /** A reference to another Workbook, a table or, in xls, a defined name. */
    case UnsupportedReference;
    /** The Workbook has no Sheet with the name cited. */
    case MissingSheet;
    /** The target File Format cannot hold another element, such as `#` or `@` in xls and ods. */
    case Unsupported;
}

/**
 * What the Writer does with a Style the target File Format cannot represent:
 * write the closest one it can, or throw `InvalidValue`.
 */
enum StyleFidelity
{
    case Approximate;
    case Strict;
}

/**
 * The underline of a Font. In that of a `TextRun`, `None` takes away the
 * underline of the Cell; in that of a `Style` it is as `null`.
 */
enum Underline
{
    case None;
    case Single;
    case Double;
    case SingleAccounting;
    case DoubleAccounting;
}

/**
 * The position of the text of a Font above or below its line, in smaller
 * characters. In that of a `TextRun`, `Baseline` takes away the script of the
 * Cell; in that of a `Style` it is as `null`.
 */
enum Script
{
    case Baseline;
    case Superscript;
    case Subscript;
}

/** The line of a Border. */
enum BorderStyle
{
    case Thin;
    case Medium;
    case Dashed;
    case Dotted;
    case Thick;
    case Double;
    case Hair;
    case MediumDashed;
    case DashDot;
    case MediumDashDot;
    case DashDotDot;
    case MediumDashDotDot;
    case SlantDashDot;
}

/** Which diagonals of a Cell have a line: up is from the bottom left corner to the top right one. */
enum DiagonalDirection
{
    case Up;
    case Down;
    case Both;
}

/** The horizontal alignment of a Style. */
enum HAlign
{
    case General;
    case Left;
    case Center;
    case Right;
    case Fill;
    case Justify;
    case CenterContinuous;
    case Distributed;
}

/** The vertical alignment of a Style. */
enum VAlign
{
    case Top;
    case Center;
    case Bottom;
    case Justify;
    case Distributed;
}

/** The order of day, month and year in the dates of a csv, for `CsvOptions`. */
enum DateOrder
{
    case DayMonthYear;
    case MonthDayYear;
    case YearMonthDay;
}

/**
 * Every exception cellstream throws implements this (spec §8.5): a panic is a
 * `\Error` outside it, an invalid option a `\ValueError`. A getter is `null`
 * when the error has no such position. A name with `Index` is 0-based; one
 * without is a 1-based number, as in the message (`row 5`, column A is 1,
 * `line 7`).
 */
interface Exception extends \Throwable
{
    /** The name of the Sheet. */
    public function getSheet(): ?string;

    /** The row, from 1. */
    public function getRow(): ?int;

    /** The row, from 0. */
    public function getRowIndex(): ?int;

    /** The column, from 1: column A is 1. */
    public function getColumn(): ?int;

    /** The column, from 0: column A is 0. */
    public function getColumnIndex(): ?int;

    /** The part of the file, such as `xl/worksheets/sheet2.xml` or the `Workbook` stream of an xls. */
    public function getPart(): ?string;

    /** The byte in the part, from 0. */
    public function getOffset(): ?int;

    /** The physical line of a csv, from 1; `getLine()` is the PHP line of `\Throwable`. */
    public function getCsvLine(): ?int;

    /** The physical line of a csv, from 0. */
    public function getCsvLineIndex(): ?int;
}

/** The operating system failed on the input, the output or the temporary directory. */
final class IoFailure extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/** The content is not recognised, or it is a File Format cellstream does not support (xlsb, fods, BIFF5 and earlier). */
final class UnsupportedFormat extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/**
 * The Workbook is encrypted: the password is missing or wrong, or cellstream
 * does not know the encryption. Not `final`, for `WrongPassword`: a class of
 * PHP that extends it must call the parent constructor.
 */
class EncryptedWorkbook extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}

    // Repeated from the interface, as in `InvalidValue`.
    public function getSheet(): ?string {}

    public function getRow(): ?int {}

    public function getRowIndex(): ?int {}

    public function getColumn(): ?int {}

    public function getColumnIndex(): ?int {}

    public function getPart(): ?string {}

    public function getOffset(): ?int {}

    public function getCsvLine(): ?int {}

    public function getCsvLineIndex(): ?int {}
}

/**
 * The Workbook is encrypted, and the password given to `Reader::open()` is
 * not its password.
 */
final class WrongPassword extends EncryptedWorkbook implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/** The file breaks its specification in a way cellstream does not tolerate; the Reader is unusable afterwards. */
final class CorruptWorkbook extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/** A limit of the target File Format is exceeded; the message names it. The call has no effect. */
final class LimitExceeded extends \DomainException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/**
 * The target File Format cannot represent a value. The call has no effect. Not
 * `final`, for `InvalidFormula`: a class of PHP that extends it must call the
 * parent constructor.
 */
class InvalidValue extends \DomainException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}

    // Repeated from the interface: without them a tool such as PHPStan takes
    // a class that extends this one for an abstract one.
    public function getSheet(): ?string {}

    public function getRow(): ?int {}

    public function getRowIndex(): ?int {}

    public function getColumn(): ?int {}

    public function getColumnIndex(): ?int {}

    public function getPart(): ?string {}

    public function getOffset(): ?int {}

    public function getCsvLine(): ?int {}

    public function getCsvLineIndex(): ?int {}
}

/**
 * The text of a Formula cannot be written, for a reason and at a position in
 * it. The call has no effect, but for a missing Sheet, which `Writer::close()`
 * finds. A limit of a Formula is a `LimitExceeded`. Its own getters too are
 * `null` in an exception built by PHP.
 */
final class InvalidFormula extends InvalidValue implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}

    /** Why the Formula was refused. */
    public function getReason(): ?FormulaErrorReason {}

    /** The character of the Formula, from 1: the `=` is 1. It counts characters as `mb_substr()` does in UTF-8, not bytes. */
    public function getPosition(): ?int {}

    /** The character of the Formula, from 0: the `=` is 0. */
    public function getPositionIndex(): ?int {}
}

/** A structure that cannot spill to disk outgrew the Memory Budget; the object is unusable afterwards. */
final class MemoryBudgetExceeded extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/** The Workbook does not allow the change, such as one with a digital signature; the message says why. */
final class EditRefused extends \RuntimeException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/**
 * The API was misused, the options conflict, or the object is unusable after
 * an earlier error, which `getPrevious()` then holds.
 */
final class InvalidUsage extends \LogicException implements Exception
{
    public function __construct(string $message = "", int $code = 0, ?\Throwable $previous = null) {}
}

/**
 * A Workbook open for Streaming Read, one Sheet at a time. The File Format is
 * recognised from the content, never from the name; csv must be declared.
 */
final class Reader
{
    /** Not callable: it throws an `\Exception`. Use `open()`. */
    public function __construct() {}

    /**
     * Opens the Workbook at `$path`: a filesystem path, `file://`, or any
     * other URL of PHP's streams, such as `php://stdin` or `data://`; one
     * that cannot seek is first copied to `$tempDir`.
     *
     * @param ?Format $format required for csv; another File Format than the content is an `InvalidUsage`
     * @param ?int $memoryBudget in bytes, at least 1 MiB; `null` takes `cellstream.memory_budget`
     * @param ?string $tempDir `null` takes `cellstream.temp_dir`, or `sys_get_temp_dir()` when empty
     * @param bool $rawDates keeps the serial dates of xlsx and xls as numbers
     * @param ?CsvOptions $csv ignored for the other File Formats, but checked
     * @param ?string $password the password of an encrypted Workbook, in UTF-8, ignored for one
     *     that is not encrypted; an empty one counts as not given. It never appears in a message
     *     or in a trace. An ods that LibreOffice 24.8 or later encrypted needs, only while
     *     opening, 64 MiB outside the Memory Budget, and an encrypted temporary file as large as
     *     the ods
     * @throws \ValueError for an invalid option
     * @throws Exception for a Workbook that cannot be opened
     */
    public static function open(
        string $path,
        ?Format $format = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $csv = null,
        #[\SensitiveParameter]
        ?string $password = null,
    ): self {}

    /**
     * The File Format of the Workbook.
     *
     * @throws Exception an `InvalidUsage` after `close()`
     */
    public function format(): Format {}

    /**
     * The names of the Sheets, in their order, hidden ones included.
     *
     * @return list<string>
     * @throws Exception
     */
    public function sheetNames(): array {}

    /**
     * Chooses a Sheet by its 0-based index or by its name: the exact name
     * wins, then the first equal regardless of case. Only the Sheet chosen
     * last can be read.
     *
     * @param string|int $nameOrIndex
     * @throws Exception an `InvalidUsage` when there is no such Sheet
     */
    public function sheet(mixed $nameOrIndex): Sheet {}

    /**
     * Chooses the first Sheet, as `sheet(0)`.
     *
     * @throws Exception
     */
    public function firstSheet(): Sheet {}

    /**
     * Chooses the Sheet that was open when the Workbook was saved, which can
     * be hidden or of any kind. It is the first Sheet when the file does not
     * say which one, as in every ods saved by Excel, or names one that is
     * not there.
     *
     * @throws Exception
     */
    public function activeSheet(): Sheet {}

    /**
     * The Sheets in their order, keyed by their 0-based index, each chosen
     * when the iteration reaches it. It behaves as a generator: `rewind()`
     * after `next()` throws `InvalidUsage`.
     *
     * @return \Iterator<int, Sheet>
     * @throws Exception
     */
    public function sheets(): Sheets {}

    /**
     * The Document Properties, with the dates in UTC.
     *
     * @throws Exception a `CorruptWorkbook` for broken properties, which leaves the Reader usable
     */
    public function properties(): DocumentProperties {}

    /**
     * What the Workbook holds and cellstream does not read, such as images,
     * charts and comments: pairs of a kind and how many, only the kinds that
     * are there, none in a csv. It reads the whole file each time, so it
     * costs a good part of a read; it can be called at any time, also while
     * the rows of a Sheet are read.
     *
     * @return list<array{UnreadContent, int}>
     * @throws Exception a `CorruptWorkbook` when a part to count, such as a
     *     drawing, is missing or broken, which leaves the Reader usable
     */
    public function unreadContents(): array {}

    /**
     * Closes the file or the stream. A second call does nothing; any other
     * method throws `InvalidUsage` afterwards. A Reader destroyed without it
     * closes silently.
     */
    public function close(): void {}
}

/** A Sheet chosen on a Reader, from `sheet()`, `firstSheet()`, `activeSheet()` or `sheets()`. */
final class Sheet
{
    public readonly string $name;

    /** The 0-based position among the Sheets of the Workbook. */
    public readonly int $index;

    public readonly SheetVisibility $visibility;

    /** A Sheet that is not a Worksheet gives no rows, no widths and no merged ranges. */
    public readonly SheetKind $kind;

    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /**
     * The rows keyed by their 1-based number in the file, each a list from
     * column A at 0 without the empty cells at the end. Without
     * `$skipEmptyRows`, a missing row between two others is `[]`. A Sheet
     * gives its rows once, and only while no other Sheet was chosen after it.
     *
     * @return Rows<mixed> an `\Iterator<int, list<mixed>>`
     * @throws Exception an `InvalidUsage` on a second call
     */
    public function rows(bool $skipEmptyRows = true): Rows {}

    /**
     * The rows as `rows()` gives them, each a list of `Cell` with `null` in a
     * column without one. A row of empty cells with a Style is not empty here,
     * while `rows()` leaves it out. A Sheet gives its rows once, by either
     * method.
     *
     * @return Rows<?Cell> an `\Iterator<int, list<?Cell>>`
     * @throws Exception an `InvalidUsage` on a second call
     */
    public function cells(bool $skipEmptyRows = true): Rows {}

    /**
     * The explicit column widths in characters, at any time: column A at 0,
     * `null` for a column of default width, up to the last explicit one.
     *
     * @return list<?float>
     * @throws Exception an `InvalidUsage` when another Sheet was chosen after this one
     */
    public function columnWidths(): array {}

    /**
     * The width in characters of the columns that `columnWidths()` gives as
     * `null` or not at all, at any time: 0 when they are hidden, `null` for
     * the 8.43 of Excel. In ods it is the width of the last columns, when
     * they are more than half of the grid, and `columnWidths()` gives them
     * too.
     *
     * @throws Exception an `InvalidUsage` when another Sheet was chosen after this one
     */
    public function defaultColumnWidth(): ?float {}

    /**
     * The merged ranges, such as `A1:C1`, once the rows are read to the end.
     *
     * @return list<string>
     * @throws Exception an `InvalidUsage` before the end of the rows or when
     *     another Sheet was chosen after this one
     */
    public function mergedRanges(): array {}

    /**
     * How many rows stay in view while the others scroll, once the rows are
     * read to the end; 0 without them, as in every ods saved by Excel. They
     * count from the first row in view when the file was saved: 2 rows frozen
     * after scrolling to row 5 are 2, and written again they freeze rows 1
     * and 2. A window split but not frozen has none.
     *
     * @throws Exception an `InvalidUsage` before the end of the rows or when
     *     another Sheet was chosen after this one
     */
    public function frozenRows(): int {}

    /**
     * How many columns stay in view while the others scroll, as `frozenRows()`.
     *
     * @throws Exception an `InvalidUsage` before the end of the rows or when
     *     another Sheet was chosen after this one
     */
    public function frozenColumns(): int {}

    /**
     * How the pages are printed, once the rows are read to the end; `null` if
     * the file does not say it, and then programs print in portrait.
     *
     * @throws Exception an `InvalidUsage` before the end of the rows or when
     *     another Sheet was chosen after this one
     */
    public function pageOrientation(): ?PageOrientation {}
}

/**
 * The iterator of `Sheet::rows()`: not part of the API, which promises an
 * `\Iterator` only.
 *
 * @internal
 * @template T the type of a column: `mixed` for `rows()`, `?Cell` for `cells()`
 * @implements \Iterator<int, list<T>>
 */
final class Rows implements \Iterator
{
    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /** @throws Exception */
    public function current(): mixed {}

    /** @throws Exception */
    public function key(): ?int {}

    /** @throws Exception an `InvalidUsage` when another Sheet was chosen */
    public function next(): void {}

    /** @throws Exception an `InvalidUsage` after `next()` */
    public function rewind(): void {}

    /** @throws Exception */
    public function valid(): bool {}
}

/**
 * The iterator of `Reader::sheets()`: not part of the API, which promises an
 * `\Iterator` only.
 *
 * @internal
 * @implements \Iterator<int, Sheet>
 */
final class Sheets implements \Iterator
{
    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /** @throws Exception */
    public function current(): mixed {}

    /** @throws Exception */
    public function key(): ?int {}

    /** @throws Exception */
    public function next(): void {}

    /** @throws Exception an `InvalidUsage` after `next()` */
    public function rewind(): void {}

    /** @throws Exception */
    public function valid(): bool {}
}

/**
 * A Workbook open for Streaming Write. `close()` is mandatory: it completes
 * the file; until then `$path` keeps what it had.
 *
 * A Writer belongs to the process that created it: used by the child of a
 * `pcntl_fork()` it throws an `IoFailure`, at a later `addRow()` or at
 * `close()`, and the parent can still complete it.
 */
final class Writer
{
    /** Not callable: it throws an `\Exception`. Use `create()`. */
    public function __construct() {}

    /**
     * Creates the Workbook at the filesystem path `$path` or `file://`,
     * written beside it and renamed over it by `close()`; or at any other URL
     * of PHP's streams, such as `php://output` or `php://filter/…`.
     *
     * @param ?Format $format `null` takes it from the extension of `$path`; required with `php://output`
     * @param ?int $memoryBudget in bytes, at least 1 MiB; `null` takes `cellstream.memory_budget`
     * @param ?string $tempDir `null` takes `cellstream.temp_dir`, or `sys_get_temp_dir()` when empty
     * @param StyleFidelity $styleFidelity with `Strict`, a Style the File Format cannot hold is an
     *     `InvalidValue` from the first `addRow()` that passes the object
     * @param ?DocumentProperties $properties a date is written as its instant, `getTimestamp()`
     * @param ?CsvOptions $csv ignored for the other File Formats, but checked
     * @param int $compression the level of xlsx and ods as in zlib, from 1, the fastest, to 9, the
     *     smallest file; ignored for csv and xls, but checked
     * @param ?string $normalFont the font of the Cells whose Style names none, which the column
     *     widths are measured in; `null` is the default of the File Format: `Calibri` in xlsx,
     *     `Arial` in xls, `Liberation Sans` in ods; ignored for csv. The widths are the ones Excel
     *     shows with Calibri 11 and 12, Aptos Narrow 11 and 12, Arial 10 and 11, and Verdana 10;
     *     any other font counts as one with digits of 7 pixels
     * @param ?float $normalFontSize the size of that font in points; `null` is the default of the
     *     File Format: 11 in xlsx, 10 in xls and ods; ignored for csv
     * @param ?string $password encrypts the Workbook, in UTF-8: an xlsx as Excel does, an ods in
     *     the standard way of ODF, both with AES-256. Excel opens no encrypted ods, not even with
     *     its password; LibreOffice does. A `\ValueError` for an xls, whose encryption is weak, for
     *     a csv, which has none, and for an empty one, a `LimitExceeded` over 255 UTF-16 code
     *     units. It never appears in a message or in a trace. An encrypted xlsx stops at 2 GiB:
     *     past it `close()` throws `LimitExceeded` and leaves the destination as it was.
     *     `VelvetSweatshop` protects no xlsx: Excel tries that password by itself, and so does
     *     `Reader::open()`
     * @throws \ValueError for an invalid option, or without `$format` an extension that names none
     * @throws Exception when the Workbook cannot be created: an `InvalidValue` or a `LimitExceeded`
     *     for a Normal font that the File Format would refuse in a Style
     */
    public static function create(
        string $path,
        ?Format $format = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        StyleFidelity $styleFidelity = StyleFidelity::Approximate,
        ?DocumentProperties $properties = null,
        ?CsvOptions $csv = null,
        int $compression = 5,
        ?string $normalFont = null,
        ?float $normalFontSize = null,
        #[\SensitiveParameter]
        ?string $password = null,
    ): self {}

    /**
     * Starts the Sheet `$name`, after the one written before.
     *
     * @param array<int, float>|null $columnWidths widths in characters, 0 to
     *     255 (0 hides the column), keyed by 0-based column in any order;
     *     `null` is `[]`
     * @param float|null $defaultColumnWidth the width in characters of every
     *     other column, 0 to 255 (0 hides them); `null` is the 8.43 of Excel
     * @param SheetVisibility $visibility ignored in a csv; an ods has no very
     *     hidden Sheet and writes it as hidden. At least one Sheet must be
     *     visible, or `close()` throws an `InvalidUsage`
     * @param bool $active whether this is the Sheet that a program shows when
     *     it opens the file; without one it is the first visible Sheet.
     *     Ignored in a csv; Excel ignores it in an ods and shows the first
     *     Sheet, LibreOffice does not
     * @param int $frozenRows how many rows from the first stay in view while
     *     the others scroll, such as 1 for a header. Ignored in a csv; Excel
     *     ignores it in an ods, LibreOffice does not
     * @param int $frozenColumns the same for the columns from A
     * @param PageOrientation|null $pageOrientation how the pages are printed,
     *     on A4 paper; with `null` the file does not say it, and programs
     *     print in portrait on their default paper. Ignored in a csv
     * @throws Exception an `InvalidUsage` for a second active Sheet, or one
     *     that is not visible; an `InvalidValue` for a name that is not UTF-8, is
     *     empty, is already used (in any case) or, in xls and xlsx, has one
     *     of `[ ] : * ? / \` or an apostrophe at either end, or for a width
     *     that is not finite or outside 0 to 255; a `LimitExceeded` for a
     *     name longer than 31 characters in xls and xlsx, for a column
     *     past the grid of the File Format, or for frozen rows or columns that
     *     leave none to scroll
     * @throws \TypeError for a string key or a width that is not an int or a float
     * @throws \ValueError for a negative key, or negative frozen rows or columns
     */
    public function addSheet(
        string $name,
        ?array $columnWidths = null,
        ?float $defaultColumnWidth = null,
        SheetVisibility $visibility = SheetVisibility::Visible,
        bool $active = false,
        int $frozenRows = 0,
        int $frozenColumns = 0,
        ?PageOrientation $pageOrientation = null,
    ): SheetWriter {}

    /**
     * Completes the Workbook and closes the stream of a URL, so that a write
     * filter emits its tail; a second call does nothing. When it fails the
     * Writer is unusable and its temporary files are gone: every other
     * method then throws an `InvalidUsage` with the failure as previous.
     *
     * @throws Exception
     */
    public function close(): void {}

    /**
     * Without `close()` the file is discarded with an `E_WARNING`. In the
     * child of a `pcntl_fork()` it is silent: the file stays with the parent.
     */
    public function __destruct() {}
}

/** The Sheet a Writer is writing, from `Writer::addSheet()`. */
final class SheetWriter
{
    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /**
     * Writes the row numbered `$at` from 1, or without it the row after the
     * last one written in this Sheet, the first one at row 1.
     *
     * An empty string is written as `null` is, and reads back as `null`: in
     * xlsx and xls Excel would keep it as a Cell that looks empty but is not
     * (`ISBLANK` gives `FALSE`), and `''` often comes from a database or a
     * csv for no value. As the Cached Result of a Formula it stays an empty
     * string, except in a csv.
     *
     * @param array<int, mixed> $values keyed by 0-based column, in any order;
     *     `null`, `string` (never inferred), `RichText`, `int`, `float`,
     *     `bool`, `ErrorValue`, `\DateTimeInterface` (its wall time, always a
     *     DateTime), `\DateInterval` (a day is 24 hours), or a `Cell` with
     *     one of these as its value, the Cached Result of its Formula
     * @param ?Style $style for the Cells without their own; the Writer keeps
     *     each Style object it sees, and a colour is 3 or 6 hex digits in
     *     any case, with or without `#`
     * @throws Exception an `InvalidValue` for a string that is not UTF-8, an
     *     `int` beyond ±2^53, `NAN`, `INF`, a year outside 1 to 9999, or a
     *     `\DateInterval` with years or months and no days of `diff()`, or
     *     an `$arrayRange` that starts at another Cell, or in xls, xlsx and
     *     ods a Formula in the range of an array Formula, or an array Formula
     *     that shares a Cell with another or with a merged range, a
     *     `LimitExceeded` for a column, a row or an `$arrayRange` past the
     *     grid of the File Format, an `InvalidUsage` for an `$arrayKind` without a Formula, an
     *     `$arrayRange` without an `$arrayKind`, an `$at` not after the last
     *     row written, after `addSheet()` started another Sheet or after the
     *     Writer's `close()`
     * @throws \TypeError for a string key, a value of another type or a run
     *     of a `RichText` that is neither a string nor a `TextRun`
     * @throws \ValueError for a negative key, an `$at` below 1 or an
     *     `$arrayRange` not in A1 notation
     */
    public function addRow(array $values, ?Style $style = null, ?int $at = null): void {}

    /**
     * Merges the Cells of `$range` before its first row is written; csv
     * drops it.
     *
     * @param string $range in A1 notation, such as `A1:C2`, letters in any
     *     case, without `$` or a Sheet name
     * @throws \ValueError for a range not in A1 notation, or whose first
     *     Cell is after the last
     * @throws Exception a `LimitExceeded` for a single Cell, a range that
     *     overlaps one merged before or leaves the grid of the File Format;
     *     in xls, xlsx and ods an `InvalidValue` for a range that shares a
     *     Cell with an array Formula;
     *     an `InvalidUsage` after its first row is written, after
     *     `addSheet()` started another Sheet or after the Writer's `close()`
     */
    public function mergeCells(string $range): void {}
}

/**
 * An existing Workbook open for Editing: `save()` writes it again, over the
 * same file or to a new one, with what no change touches as it was, also what
 * cellstream does not read, such as charts, comments and macros.
 *
 *     $editor = Editor::open('template.xlsx');
 *     $editor->setCell('B5', 'Rossi');
 *     $editor->setStyle('B5:C5', new Style(font: new Font(bold: true)));
 *     $editor->appendRow(['Total', 12.5]);
 *     $editor->save('invoice.xlsx');
 *
 * The changes go to the first visible worksheet until `selectSheet()`. They
 * come in any order, and on a Cell the last one counts. One that is refused at
 * once has no effect, and the Editor goes on; one that the content of the file
 * does not allow, such as on a Cell that a merged range covers, is an
 * `EditRefused` of `save()`. An Editor does not give the values of the Cells:
 * open a `Reader` on the same file.
 *
 * After a change of a value or a Formula the saved Workbook has no Cached
 * Results but those given with the new Formulas: Excel and LibreOffice compute
 * when they open it, a program that does not compute, `Reader` too, finds the
 * Formulas without a value. An xls keeps them, old until a program computes
 * and saves it again.
 *
 * A csv, opened with `format: Format::Csv`, has the one Sheet `Sheet1` and no
 * Styles. Only the changed fields are written again, as a `Writer` writes
 * them, in the encoding of the file: all other bytes stay as they were.
 *
 * Nothing checks whether another program changed the file in the meantime: the
 * last one that saves wins.
 */
final class Editor
{
    /** Not callable: it throws an `\Exception`. Use `open()`. */
    public function __construct() {}

    /**
     * Opens the Workbook at `$path`, as `Reader::open()` does: a filesystem
     * path, `file://`, or any other URL of PHP's streams.
     *
     * @param ?Format $format another File Format than the content is an `InvalidUsage`
     * @param ?int $memoryBudget in bytes, at least 1 MiB, for the changes too but not for the rows
     *     of `appendRow()`; `null` takes `cellstream.memory_budget`
     * @param ?string $tempDir `null` takes `cellstream.temp_dir`, or `sys_get_temp_dir()` when empty
     * @param ?CsvOptions $csv ignored for the other File Formats, but checked
     * @param ?string $password as in `Reader::open()`; `save()` encrypts with it again
     * @throws \ValueError for an invalid option
     * @throws Exception for a Workbook that cannot be opened, and an `EditRefused` for one with a
     *     digital signature, which any change makes invalid
     */
    public static function open(
        string $path,
        ?Format $format = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        ?CsvOptions $csv = null,
        #[\SensitiveParameter]
        ?string $password = null,
    ): self {}

    /**
     * The names of the Sheets, in their order.
     *
     * @return list<string>
     * @throws Exception an `InvalidUsage` after `save()`
     */
    public function sheetNames(): array {}

    /**
     * Chooses the Sheet of the next changes, any number of times and in any
     * order.
     *
     * @param string|int $nameOrIndex the name, in any case if none is equal, or the 0-based index
     * @return int the 0-based index of the Sheet
     * @throws Exception an `InvalidUsage` for no such Sheet, one that is not a worksheet, or after
     *     `save()`
     */
    public function selectSheet(mixed $nameOrIndex): int {}

    /**
     * Adds a Sheet after the others, with the arguments of `Writer::addSheet()`,
     * and makes it the current one: its Cells come with `setCell()` and
     * `appendRow()`. The Workbook opens on it only with `$active`. In xlsx and
     * ods only, for now.
     *
     * @param ?array<int, float> $columnWidths the widths in characters, keyed by 0-based column
     * @return int the 0-based index of the new Sheet
     * @throws \TypeError for a string key of `$columnWidths`, or a width that is not a number
     * @throws \ValueError for a negative key, `$frozenRows` or `$frozenColumns`
     * @throws Exception an `InvalidValue` for a name or a width that cannot be written, a
     *     `LimitExceeded` past a limit of the File Format, an `UnsupportedFormat` for xls, an
     *     `InvalidUsage` after `save()`
     */
    public function addSheet(
        string $name,
        ?array $columnWidths = null,
        ?float $defaultColumnWidth = null,
        SheetVisibility $visibility = SheetVisibility::Visible,
        bool $active = false,
        int $frozenRows = 0,
        int $frozenColumns = 0,
        ?PageOrientation $pageOrientation = null,
    ): int {}

    /**
     * Gives a Sheet of any kind the name `$newName`, which changes wherever the
     * Workbook cites the Sheet, but not in texts and macros. The Cached Results
     * go. In xlsx and ods only, for now.
     *
     * @param string|int $nameOrIndex as in `selectSheet()`
     * @throws Exception an `InvalidValue` for a name that the File Format does not take, an
     *     `UnsupportedFormat` for xls, an `InvalidUsage` for no such Sheet or after
     *     `save()`
     */
    public function renameSheet(mixed $nameOrIndex, string $newName): void {}

    /**
     * Removes a Sheet of any kind with all that is in it; those after it go
     * down by one index. `save()` refuses it if something else in the Workbook
     * cites the Sheet. The Cached Results go. In xlsx and ods only, for now.
     *
     * @param string|int $nameOrIndex as in `selectSheet()`
     * @throws Exception an `InvalidUsage` for no such Sheet, the last visible one, or after
     *     `save()`, an `UnsupportedFormat` for xls
     */
    public function removeSheet(mixed $nameOrIndex): void {}

    /**
     * Changes the widths of the columns given, in the current Sheet: in
     * characters, where 0 hides the column, another width shows it again and
     * `null` takes it back to the default width of the Sheet. The other columns
     * stay as they are. In xlsx and ods only, for now.
     *
     * @param array<int, ?float> $columnWidths keyed by 0-based column
     * @throws \TypeError for a string key, or a width that is not a number or `null`
     * @throws \ValueError for a negative key
     * @throws Exception an `InvalidValue` or a `LimitExceeded` for a width or a column that the
     *     File Format cannot hold, an `UnsupportedFormat` for xls, an `InvalidUsage` after `save()`
     */
    public function setColumnWidths(array $columnWidths): void {}

    /**
     * Changes the width of the columns of the current Sheet without one of
     * their own; `null` is the standard one, and 0 hides them. In xlsx and ods
     * only, for now.
     *
     * @throws Exception an `InvalidValue` for a width out of range, an `UnsupportedFormat` for
     *     xls, an `InvalidUsage` after `save()`
     */
    public function setDefaultColumnWidth(?float $defaultColumnWidth): void {}

    /**
     * Merges the Cells of `$range` in the current Sheet, which then shows only
     * the first one. `save()` refuses a value in another one, unless
     * `setCell()` empties that Cell. In xlsx and ods only, for now.
     *
     * @param string $range in A1 notation, such as `A1:C2`
     * @throws \ValueError for a range not in A1 notation, or whose first Cell is after the last
     * @throws Exception a `LimitExceeded` for one Cell or a range past the grid, an
     *     `UnsupportedFormat` for xls, an `InvalidUsage` after `save()`
     */
    public function mergeCells(string $range): void {}

    /**
     * Splits every merge of the current Sheet that shares a Cell with `$range`,
     * also one that is not all in it. In xlsx and ods only, for now.
     *
     * @param string $range in A1 notation, such as `A1:C2` or `A1`
     * @throws \ValueError for a range not in A1 notation, or whose first Cell is after the last
     * @throws Exception a `LimitExceeded` for a range past the grid, an `UnsupportedFormat` for
     *     xls, an `InvalidUsage` after `save()`
     */
    public function unmergeCells(string $range): void {}

    /**
     * Changes the Document Properties that `$properties` has, the custom ones
     * one by one, by name; the others stay. In xlsx and ods only, for now.
     *
     * @throws Exception an `InvalidValue` for a property that the File Format cannot hold, an
     *     `UnsupportedFormat` for xls, an `InvalidUsage` after `save()`
     */
    public function setProperties(DocumentProperties $properties): void {}

    /**
     * Takes away every Document Property, dates and custom ones included. In
     * ods the name of who printed the file (`meta:printed-by`) and the date of
     * that (`meta:print-date`) stay. In xlsx and ods only, for now.
     *
     * @throws Exception an `UnsupportedFormat` for xls, an `InvalidUsage` after `save()`
     */
    public function clearProperties(): void {}

    /**
     * Changes the value or the Formula of a Cell, which keeps its Style; one
     * that the file does not have is made, with the Style of its row or
     * column. `null` empties it.
     *
     * The Style of a `Cell` changes only what it says, as `setStyle()`. A
     * `Cell` with an `$arrayKind` is a new array Formula, and the other Cells
     * of its range are emptied. A date in a Cell whose number format does not
     * show it takes the default one.
     *
     * @param string $cell one Cell in A1 notation, such as `B5` or `B5:B5`, letters in any case,
     *     without `$` or a Sheet name
     * @param mixed $value a value or a `Cell`, as those of `SheetWriter::addRow()`
     * @throws \TypeError for a value of another type
     * @throws \ValueError for a range of more Cells, or a text that is not A1 notation
     * @throws Exception as `SheetWriter::addRow()`, and an `InvalidUsage` after `save()`
     */
    public function setCell(string $cell, mixed $value): void {}

    /**
     * As `setCell()`, by numbers: B5 is row 5, column 2.
     *
     * @param int $row from 1
     * @param int $column from 1
     * @throws \TypeError for a value of another type
     * @throws \ValueError for a number below 1
     * @throws Exception as `setCell()`
     */
    public function setCellAt(int $row, int $column, mixed $value): void {}

    /**
     * As `setCell()`, by indexes: B5 is row 4, column 1.
     *
     * @param int $rowIndex from 0
     * @param int $columnIndex from 0
     * @throws \TypeError for a value of another type
     * @throws \ValueError for a negative index
     * @throws Exception as `setCell()`
     */
    public function setCellAtIndex(int $rowIndex, int $columnIndex, mixed $value): void {}

    /**
     * Changes the Style of the Cells of `$range`, only in what `$style` says:
     * the rest stays. The Cells that the file does not have are made, empty:
     * `A1:A1048576` writes a million Cells.
     *
     * `false`, `Underline::None`, `Script::Baseline` and `HAlign::General`
     * take away what the Cell has; a fill and a border go only with
     * `clearStyle()`.
     *
     * @param string $range in A1 notation, such as `A1:C2` or `A1`
     * @throws \ValueError for a range not in A1 notation, or whose first Cell is after the last
     * @throws Exception an `InvalidValue` or a `LimitExceeded` for a Style or a range that the File
     *     Format cannot hold, an `InvalidUsage` after `save()`
     */
    public function setStyle(string $range, Style $style): void {}

    /**
     * Takes the Style away from the Cells of `$range`, which take the default
     * one of the Workbook. No Cell is made.
     *
     * @param string $range in A1 notation, such as `A1:C2` or `A1`
     * @throws \ValueError for a range not in A1 notation, or whose first Cell is after the last
     * @throws Exception a `LimitExceeded` for a range past the grid, an `InvalidUsage` after `save()`
     */
    public function clearStyle(string $range): void {}

    /**
     * Adds a row after the last one with a value or a Formula, once every
     * other change is made; an empty array leaves a blank row. The rows wait
     * in a temporary file, so there can be any number of them. Just below a
     * table of Excel without a totals row they make it larger.
     *
     * An error has the column and not the row, which only `save()` knows, and
     * an array Formula takes no `$arrayRange`.
     *
     * @param array<int, mixed> $values as those of `SheetWriter::addRow()`
     * @throws \TypeError for a string key or a value of another type
     * @throws \ValueError for a negative key
     * @throws Exception as `SheetWriter::addRow()`, and an `InvalidUsage` after `save()`
     */
    public function appendRow(array $values): void {}

    /**
     * Writes the Workbook and closes the Editor, even if it fails: every
     * method then throws an `InvalidUsage`, with the failure of the writing as
     * previous. A file is written beside its path and renamed over it, so what
     * was there stays if anything fails; at any other URL of PHP's streams,
     * such as `php://output`, nothing is sent before the Workbook is complete.
     *
     * @param ?string $path `null` is the file of `open()`, and an `InvalidUsage` after a URL. The
     *     extension of another path must not say something else than the file, such as `.xlsm` for
     *     one that is an `.xlsx`
     * @param ?string $password encrypts the Workbook, as in `Writer::create()`; `null` keeps the one
     *     that opened it
     * @param bool $removePassword saves an encrypted Workbook without its password, for anyone to
     *     read; ignored for one that is not encrypted
     * @throws \ValueError for an empty password, or both `$password` and `$removePassword`
     * @throws Exception an `EditRefused`, with its Sheet and Cell, for a change that the Workbook
     *     does not allow; an `InvalidUsage` for such an extension; an `IoFailure` if it cannot be
     *     written
     */
    public function save(
        ?string $path = null,
        #[\SensitiveParameter]
        ?string $password = null,
        bool $removePassword = false,
    ): void {}

    /**
     * Changes that were not saved are discarded with an `E_WARNING`; without
     * changes, and in the child of a `pcntl_fork()`, it is silent.
     */
    public function __destruct() {}
}

/**
 * What `convert()` or a method of `Export` lost. The losses are what cellstream reads and the new file
 * cannot hold; the unread contents are what no Reader gives, always lost. The
 * approximation of a Style is in neither.
 */
final class ConversionReport
{
    /**
     * By reason, in the order they were first found.
     *
     * @var list<Losses>
     */
    public readonly array $losses;

    /**
     * As `Reader::unreadContents()`: pairs of a kind and how many.
     *
     * @var list<array{UnreadContent, int}>
     */
    public readonly array $unreadContents;

    /**
     * `true` if a part of the source to count, such as a drawing, is missing
     * or broken: there may be more than `$unreadContents`.
     */
    public readonly bool $unreadContentsIncomplete;

    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /** Whether nothing was lost, unread contents included; `false` also if their count is incomplete. */
    public function isEmpty(): bool {}
}

/** The losses of one reason in a `ConversionReport`. */
final class Losses
{
    public readonly LossReason $reason;

    /** How many times. */
    public readonly int $count;

    /**
     * The first 10, fewer if they do not fit in the Memory Budget: each is the
     * exception that `$strict` would throw, with its Sheet, row and column
     * and, for a Formula `$to` refused, an `InvalidFormula` with its reason.
     *
     * @var list<Exception>
     */
    public readonly array $first;

    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}
}

/**
 * Exports the data of a Workbook to a format that is not a spreadsheet, one
 * row at a time in constant memory: each method reads `$from` and writes a new
 * file at `$to`.
 *
 *     $report = Export::json('orders.xlsx', 'orders.json', headerRow: 1);
 *     Export::sql('orders.xlsx', 'orders.sql', 1, 'Orders', Database::MySql, 'orders');
 *
 * Only the values go there, and in JSON and XML the Formulas beside them:
 * Styles, column widths and merged ranges are ignored, and are not a loss.
 *
 * `$headerRow` has no default: it is the number of the row with the names of
 * the fields, as Excel shows it, or `null` for a Sheet without one. Only the
 * rows below it are exported. A column without a name has its letter (`B`),
 * and a name already used gets a number (`Total_2`). Every row has all the
 * fields, and an empty row is left out.
 *
 * Dates are in ISO 8601 (`2026-12-25T10:30:00`), durations as `36:30:00`,
 * numbers as in a csv. An empty Cell and an Error Value are `null`, or an
 * empty field in TSV and Markdown; the Error Value is a loss of the report.
 *
 * The arguments that every method has are those of `convert()`:
 *
 * - `$from` and `$to` are filesystem paths or `file://`, not the same file;
 *   `$to` never holds a partial file, and an existing one stays as it was if
 *   anything fails;
 * - `$strict` throws the first loss instead of listing it, but for the unread
 *   contents;
 * - `$valuesOnly` leaves out the Formulas, which are then not a loss;
 * - `$fromFormat`, `$memoryBudget`, `$tempDir`, `$rawDates`, `$fromCsv` and
 *   `$fromPassword` are for the reading of `$from`, as in `Reader::open()`;
 *   the losses, with what else the export holds, have a `$memoryBudget` of
 *   their own, of the same size;
 * - `$removePassword` is needed to export a `$from` with a password, whose
 *   content anyone can then read.
 *
 * Every method throws a `\ValueError` for an invalid option, and as an
 * `Exception` an `InvalidUsage` for the same file twice, a `$sheet` that is not
 * there or is not a worksheet, a Workbook without worksheets or a `$from` with
 * a password without `$removePassword`; with `$strict` the first loss; those of
 * `Reader::open()`, and an `IoFailure` if `$to` cannot be written.
 */
final class Export
{
    /** Not callable: it throws an `\Exception`. */
    public function __construct() {}

    /**
     * To JSON, with the Formulas, if the row has any. The `row` is the number that Excel shows.
     *
     *     {"sheets": [{"name": "Orders", "rows": [
     *       {"row": 2, "values": {"Customer": "Ada", "Total": 12.5}, "formulas": {"Total": "=B2*C2"}}
     *     ]}]}
     *
     * Without `$sheet`, a Sheet that is not a worksheet, such as a chart, is a loss.
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int|null $sheet by name or 0-based index; `null` is every worksheet, the hidden
     *     ones too
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class
     */
    public static function json(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet = null,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
    ): ConversionReport {}

    /**
     * To JSON Lines, an object for each row on its own line; each Formula is a loss.
     *
     *     {"Customer": "Ada", "Total": 12.5}
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int $sheet by name or 0-based index
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class
     */
    public static function jsonLines(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
    ): ConversionReport {}

    /**
     * To TSV in UTF-8, a line for each row with its fields separated by tabs and
     * quoted as in a csv; each Formula is a loss. The first line has the names
     * of the fields, without a `$headerRow` there are the rows only.
     *
     * A text is written as it is, also one that starts with `=`, which a
     * spreadsheet that opens the file reads as a Formula. For the texts of people
     * you do not trust, `$escapeFormulas` puts a `'` before a string that starts
     * with `=`, `+`, `-`, `@`, tab or CR, as in `CsvOptions`.
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int $sheet by name or 0-based index
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class
     */
    public static function tsv(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
        bool $escapeFormulas = false,
    ): ConversionReport {}

    /**
     * To Markdown, for each Sheet its name as a title and a table of GitHub
     * Flavored Markdown; each Formula is a loss. A text is seen as it is in the
     * Cell: the characters of Markdown have a `\` before them, and a line end is
     * `<br>`.
     *
     *     ## Orders
     *
     *     | Customer | Total |
     *     | --- | --- |
     *     | Ada | 12.5 |
     *
     * Without `$sheet`, a Sheet that is not a worksheet, such as a chart, is a loss.
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int|null $sheet by name or 0-based index; `null` is every worksheet, the hidden
     *     ones too
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class
     */
    public static function markdown(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet = null,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
    ): ConversionReport {}

    /**
     * To XML, an element for each row, with the Formulas. The types are `string`,
     * `number`, `null`, `boolean`, `date`, `datetime` and `duration`.
     *
     *     <sheet name="Orders">
     *     <row number="2"><value name="Total" type="number" formula="=B2*C2">12.5</value></row>
     *     </sheet>
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int $sheet by name or 0-based index
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class
     */
    public static function xml(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
    ): ConversionReport {}

    /**
     * To SQL, an `INSERT` for each row, all in one transaction; each Formula is a
     * loss. The table must be there: no `CREATE TABLE` is written. Dates and
     * durations are texts. Without a `$headerRow` the columns are not named.
     *
     * Load the file with `mysql --default-character-set=utf8mb4`, with `psql`, or
     * with `sqlite3 -bail`, which without `-bail` goes on after an error and keeps
     * the other rows.
     *
     * @param ?int $headerRow the row with the names of the fields, from 1, or `null` if there is none
     * @param string|int $sheet by name or 0-based index
     * @param Database $database the one that reads the file
     * @param string $table one name, also with a dot in it
     * @throws \ValueError for an invalid argument
     * @throws Exception see the class; an `InvalidUsage` also for a `$table` the database cannot have
     */
    public static function sql(
        string $from,
        string $to,
        ?int $headerRow,
        mixed $sheet,
        Database $database,
        string $table,
        bool $strict = false,
        bool $valuesOnly = false,
        ?Format $fromFormat = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter]
        ?string $fromPassword = null,
        bool $removePassword = false,
    ): ConversionReport {}
}

/**
 * A Cell with its value, its Formula in Canonical Formula Syntax and its
 * Style. The constructor checks nothing, and keeps a Formula that is not
 * UTF-8: the Writer checks the Cell when it writes it. Read from a Workbook,
 * `$hasFormula` is `true` with `$formula` `null` for a Formula that cannot be
 * translated. Writing a property throws an `\Error` and leaves it as it
 * is.
 *
 * A Formula whose result is an array needs its `$arrayKind`, because a file
 * has to say which Formulas may give one: without it Excel shows
 * `=@SORT(A1:A3)`, with one result.
 *
 *     $sheet->addRow([4 => new Cell(1, '=SORT(A1:A3)', arrayKind: ArrayKind::Dynamic)]);
 *
 * `$arrayRange` is in A1 notation and starts at the Cell of the Formula, such
 * as `E1:E3`; without it the array is that Cell alone, from which Excel
 * spills a dynamic one by itself. Both are `null` in a Cell read without an
 * array Formula, and in the other Cells an array fills. Of an array Formula
 * read with `$formula` `null` the Writer writes only the value.
 *
 * Of a Cell read whose string has runs with Fonts of their own `$value` is
 * the text and `$richText` the runs: written back as it is, it keeps them.
 */
final class Cell
{
    /** The runs of the string, if it has them; built here, `$value` if it is a `RichText`. */
    public readonly ?RichText $richText;

    /** Whether the Cell has a Formula; built here, whether `$formula` is given. */
    public readonly bool $hasFormula;

    public function __construct(
        public readonly mixed $value = null,
        public readonly ?string $formula = null,
        public readonly ?Style $style = null,
        public readonly ?ArrayKind $arrayKind = null,
        public readonly ?string $arrayRange = null,
    ) {}
}

/**
 * A string made of runs, each with its own Font, to write as the value of a
 * Cell:
 *
 *     $sheet->addRow([new RichText(['Total ', new TextRun('due', new Font(bold: true))])]);
 *
 * As the Cached Result of a Formula, and in a csv, only its text is written.
 * A Cell read has the text as its `$value` and this as its `$richText`, with
 * every run a `TextRun` whose Font says only what differs from the Cell, and
 * none if no run does. The constructor does not check the runs: `addRow()`
 * throws a `\TypeError` for one that is neither a string nor a `TextRun`, and
 * an `InvalidValue` for one that is not UTF-8.
 */
final class RichText
{
    /** @param list<string|TextRun> $runs in order; a string has the Font of the Cell */
    public function __construct(public readonly array $runs) {}
}

/**
 * A run of a `RichText`. What its Font does not give, and without a Font
 * everything, is of the Font of the Cell.
 */
final class TextRun
{
    public function __construct(
        public readonly string $text,
        public readonly ?Font $font = null,
    ) {}
}

/**
 * An error value of a Cell, such as `#DIV/0!`. The constructor does not check
 * the code: writing an unknown one, or one that is not UTF-8, throws
 * `InvalidValue`. Writing the property throws an `\Error` and leaves it
 * as it is.
 */
final class ErrorValue
{
    public function __construct(public readonly string $code) {}
}

/**
 * The Document Properties of a Workbook: `null` is not set, the empty string
 * is set and empty. The constructor checks nothing, and keeps a string that is
 * not UTF-8: the Writer does in `create()`. A date stays the object passed
 * in. Writing a property throws an `\Error` and leaves it as it is.
 *
 * `$custom` holds the custom properties by name, each a string, an int, a
 * float, a bool or a date, which comes back in UTC. A name such as `42` is an
 * int key, as in any array of PHP. A null is a property that is not set, and
 * is not written. `create()` throws `InvalidValue` for two names equal
 * regardless of case, an empty name, a name with a null character and a number
 * that is not finite,
 * `LimitExceeded` for a name over 255 characters, and a `\TypeError` for a
 * value of another type. An ods holds the category, the manager, the company
 * and the status there too, with the names LibreOffice gives them,
 * `OOXMLCorePropertyCategory`, `Manager`, `Company` and
 * `OOXMLCorePropertyContentStatus`: a custom string with one of these names
 * comes back as that property, and with that property set too `create()`
 * throws `InvalidValue`.
 */
final class DocumentProperties
{
    /** @param array<array-key, string|int|float|bool|\DateTimeInterface|null> $custom */
    public function __construct(
        public readonly ?string $title = null,
        public readonly ?string $subject = null,
        public readonly ?string $author = null,
        public readonly ?string $keywords = null,
        public readonly ?string $description = null,
        public readonly ?string $lastModifiedBy = null,
        public readonly ?\DateTimeInterface $created = null,
        public readonly ?\DateTimeInterface $modified = null,
        public readonly ?string $category = null,
        public readonly ?string $manager = null,
        public readonly ?string $company = null,
        public readonly ?string $status = null,
        public readonly array $custom = [],
    ) {}
}

/**
 * The options of a csv (§9.4); ignored for the other File Formats. The constructor
 * keeps any string, even one that is not UTF-8: `Reader::open` and
 * `Writer::create` throw a `\ValueError` for an invalid option. `delimiter`,
 * `enclosure` and `escape` are ASCII characters different from one another,
 * never CR or LF; `lineEnding` is `"\r\n"`, `"\n"` or `"\r"`; `bom` needs
 * UTF-8, UTF-16 or UTF-32. Writing a property throws an `\Error` and
 * leaves it as it is.
 *
 * Unlike `fgetcsv()`, the escape is not kept in the value: inside an enclosed
 * field it gives the character after it (`"a\"b"` is `a"b`).
 *
 * With `inferTypes`, reading also recognises the local forms declared here,
 * never guessed: `dateOrder` with `dateSeparator` (`/`, `-` or `.`), always
 * together, for the dates such as `1/3/2024`, also with `13:45` or `13:45:00`
 * after a space, and `thousandsSeparator` (`.`, `,`, `'`, a space, U+00A0 or
 * U+202F, not the `decimalSeparator`) for the numbers such as `1.000,5`.
 * Writing ignores the three.
 */
final class CsvOptions
{
    public function __construct(
        public readonly ?string $delimiter = null,
        public readonly string $enclosure = "\"",
        public readonly ?string $escape = null,
        public readonly string $encoding = "UTF-8",
        public readonly string $lineEnding = "\r\n",
        public readonly bool $sepLine = false,
        public readonly bool $bom = false,
        public readonly bool $inferTypes = false,
        public readonly string $decimalSeparator = ".",
        public readonly bool $escapeFormulas = false,
        public readonly ?DateOrder $dateOrder = null,
        public readonly ?string $dateSeparator = null,
        public readonly ?string $thousandsSeparator = null,
    ) {}
}

/**
 * The Style of a row or a Cell (spec §5.3): `null` is the default of the File
 * Format. The fill and the colors are `#RRGGBB`, the rotation in degrees, the
 * number format in the syntax of Excel, the indent in levels, 0 to 250. Nothing is checked here, not even
 * UTF-8, in the Style, its Font or its Borders: the Writer checks a Style at
 * the first `addRow()` that uses it.
 */
final class Style
{
    public function __construct(
        public readonly ?Font $font = null,
        public readonly ?string $fill = null,
        public readonly ?Borders $borders = null,
        public readonly ?HAlign $hAlign = null,
        public readonly ?VAlign $vAlign = null,
        public readonly ?bool $wrapText = null,
        public readonly ?bool $shrinkToFit = null,
        public readonly ?int $rotation = null,
        public readonly ?bool $verticalText = null,
        public readonly ?bool $locked = null,
        public readonly ?bool $hidden = null,
        public readonly ?string $numberFormat = null,
        public readonly ?int $indent = null,
    ) {}

    /** A copy with the given properties changed; `null` keeps one, `without()` sets one back to `null`. */
    public function with(
        ?Font $font = null,
        ?string $fill = null,
        ?Borders $borders = null,
        ?HAlign $hAlign = null,
        ?VAlign $vAlign = null,
        ?bool $wrapText = null,
        ?bool $shrinkToFit = null,
        ?int $rotation = null,
        ?bool $verticalText = null,
        ?bool $locked = null,
        ?bool $hidden = null,
        ?string $numberFormat = null,
        ?int $indent = null,
    ): self {}

    /**
     * A copy with the named properties back to `null`.
     *
     * @throws \ValueError for an unknown name
     * @throws \ArgumentCountError for an argument by name
     */
    public function without(string ...$properties): self {}
}

/** The Font of a Style; the size is in points, the color `#RRGGBB`. */
final class Font
{
    public function __construct(
        public readonly ?string $name = null,
        public readonly ?float $size = null,
        public readonly ?bool $bold = null,
        public readonly ?bool $italic = null,
        public readonly ?Underline $underline = null,
        public readonly ?bool $strikethrough = null,
        public readonly ?string $color = null,
        public readonly ?Script $script = null,
    ) {}

    /** A copy with the given properties changed; `null` keeps one. */
    public function with(
        ?string $name = null,
        ?float $size = null,
        ?bool $bold = null,
        ?bool $italic = null,
        ?Underline $underline = null,
        ?bool $strikethrough = null,
        ?string $color = null,
        ?Script $script = null,
    ): self {}

    /**
     * A copy with the named properties back to `null`.
     *
     * @throws \ValueError for an unknown name
     * @throws \ArgumentCountError for an argument by name
     */
    public function without(string ...$properties): self {}
}

/** The four Borders of a Style and its Diagonal; `null` is no line there. */
final class Borders
{
    public function __construct(
        public readonly ?Border $top = null,
        public readonly ?Border $right = null,
        public readonly ?Border $bottom = null,
        public readonly ?Border $left = null,
        public readonly ?Diagonal $diagonal = null,
    ) {}

    /** The same Border on each side, without a Diagonal. */
    public static function all(BorderStyle $style, ?string $color = null): self {}

    /**
     * A copy with the named properties back to `null`.
     *
     * @throws \ValueError for an unknown name
     * @throws \ArgumentCountError for an argument by name
     */
    public function without(string ...$properties): self {}
}

/** One side of the Borders of a Style; the color is `#RRGGBB`. */
final class Border
{
    public function __construct(
        public readonly BorderStyle $style,
        public readonly ?string $color = null,
    ) {}

    /** A copy with the given properties changed; `null` keeps one. */
    public function with(?BorderStyle $style = null, ?string $color = null): self {}

    /**
     * A copy with the named properties back to `null`.
     *
     * @throws \ValueError for an unknown name, and for `style`, which is never `null`
     * @throws \ArgumentCountError for an argument by name
     */
    public function without(string ...$properties): self {}
}

/** The diagonal lines of a Cell: one Border for both directions. */
final class Diagonal
{
    public function __construct(
        public readonly DiagonalDirection $direction,
        public readonly Border $border,
    ) {}

    /** A copy with the given properties changed; `null` keeps one. */
    public function with(?DiagonalDirection $direction = null, ?Border $border = null): self {}
}
