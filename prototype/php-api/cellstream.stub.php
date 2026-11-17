<?php

/**
 * PROTOTYPE — throwaway. Draft of the PHP API surface of cellstream v1.
 * Not loadable: signatures only, to read and react to.
 *
 * Markers:
 *   [F] depends on a fog item of the map (decided elsewhere, here only a placeholder)
 */

namespace CellStream;

// ─────────────────────────────────────────────────────────────── Reading

/**
 * Streaming Read of a Workbook. One forward pass: sheets come in file order,
 * rows in ascending order, and each Sheet can be iterated only once.
 */
final class Reader
{
    /**
     * @param string $path     Local path or stream URI (php://stdin, php://memory are spooled to temp_dir).
     * @param Format|null $format  null = sniff the content (magic bytes: CFB → xls, ZIP + [Content_Types] → xlsx,
     *                         ZIP + mimetype → ods; anything else → UnsupportedFormat). csv has no signature,
     *                         so it must always be declared with Format::Csv. Never trusts the
     *                         extension, because uploaded files ($_FILES tmp_name) have none.
     * @param int|null $memoryBudget  Bytes; null = INI cellstream.memory_budget (default 64M).
     * @param string|null $tempDir    null = INI cellstream.temp_dir (default sys_get_temp_dir()).
     * @param bool $rawDates   true = date-formatted numbers stay Number (serial), no Date/DateTime/Duration.
     * @param CsvOptions|null $csv  Applied only when the format is csv; ignored otherwise.
     *
     * @throws UnsupportedFormat  unrecognised content (e.g. xlsb, fods, an undeclared csv)
     * @throws EncryptedWorkbook  password-protected file (recognised and refused in v1)
     * @throws CorruptWorkbook
     */
    public static function open(
        string $path,
        ?Format $format = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        bool $rawDates = false,
        ?CsvOptions $csv = null,
    ): self {}

    public function format(): Format {}

    /**
     * Sheets in file order, lazily. One Sheet is read at a time: advancing to the
     * next Sheet (or calling sheet()) invalidates the rows of the previous one.
     *
     * @return \Generator<int, Sheet>  key = 0-based sheet index
     */
    public function sheets(): \Generator {}

    /**
     * Names of all Sheets in file order. Cheap on xlsx/xls; on ods costs a pass
     * over content.xml (constant memory).
     * @return list<string>
     */
    public function sheetNames(): array {}

    /**
     * Random access to one Sheet, in any order, also backwards. Invalidates the
     * Sheet being iterated. On ods costs a pass over content.xml up to that Sheet.
     * @throws \OutOfBoundsException  no such name or index
     */
    public function sheet(string|int $nameOrIndex): Sheet {}

    /** Convenience: the first Sheet (the only one for csv). */
    public function firstSheet(): Sheet {}

    /** Releases file handles and temp files. Also done by the destructor. */
    public function close(): void {}
}

final class Sheet
{
    public readonly string $name;
    public readonly int $index;
    public readonly SheetVisibility $visibility;

    /**
     * Rows as plain PHP values (see the Value mapping in "Modello dei valori di una Cell").
     *
     * Key = 1-based row number as in the file, so gaps are visible.
     * Value = list<mixed> indexed from 0 (column A = 0), dense, trailing Empty trimmed.
     *
     * @param bool $skipEmptyRows  false = also yield [] for missing/blank rows between data rows.
     * @return \Generator<int, list<null|string|int|float|bool|ErrorValue|\DateTimeImmutable|\DateInterval>>
     * @throws \LogicException  if iterated twice, or after moving to another Sheet
     */
    public function rows(bool $skipEmptyRows = true): \Generator {}

    /**
     * Same as rows() but every cell is a Cell object, with Formula and Style.
     * Slower and heavier: only when you need more than the values.
     *
     * @return \Generator<int, list<Cell|null>>  null = cell not present in the file
     */
    public function cells(bool $skipEmptyRows = true): \Generator {}

    /**
     * Merged ranges of this Sheet. Available only after rows()/cells() has been fully
     * consumed (xlsx/xls store them after the cell data).
     * @return list<string>  e.g. ['A1:C1']
     * @throws \LogicException  if the rows have not been consumed yet
     */
    public function mergedRanges(): array {}

    /**
     * Column widths in "characters", index 0 = column A, null = default width.
     * Same rule as mergedRanges(), for consistency across formats.
     * @return list<float|null>
     * @throws \LogicException  if the rows have not been consumed yet
     */
    public function columnWidths(): array {}
}

/** A cell read with cells(), or a cell to write with a Formula/Style. Immutable. */
final class Cell
{
    public function __construct(
        /** The Value; for a Formula this is its Cached Result (null if missing). */
        public readonly null|string|int|float|bool|ErrorValue|\DateTimeInterface|\DateInterval $value = null,
        /** Formula text. Syntax and leading '=' [F] "Sintassi delle Formule tra File Format" */
        public readonly ?string $formula = null,
        public readonly ?Style $style = null,
    ) {}
}

final class ErrorValue
{
    /** e.g. '#DIV/0!', '#N/A', or an unknown code kept as-is. */
    public function __construct(public readonly string $code) {}
}

enum Format: string
{
    case Csv = 'csv';
    case Xls = 'xls';
    case Xlsx = 'xlsx';   // reading also accepts xlsm
    case Ods = 'ods';
}

enum SheetVisibility
{
    case Visible;
    case Hidden;
    case VeryHidden;
}

/** [F] "Opzioni csv": placeholder with the obvious knobs only. */
final class CsvOptions
{
    public function __construct(
        public readonly string $delimiter = ',',
        public readonly string $enclosure = '"',
        /** Explicit, never auto-detected. A UTF-8 BOM is always honoured in reading. */
        public readonly string $encoding = 'UTF-8',
        /** Writing only: prepend a UTF-8 BOM so Excel opens accented text correctly. */
        public readonly bool $bom = false,
    ) {}
}

// ─────────────────────────────────────────────────────────────── Writing

/**
 * Streaming Write of a Workbook. One Sheet open at a time; rows appended in order.
 * Nothing is valid on disk until close() returns.
 */
final class Writer
{
    /**
     * @param string $path  Local path or php://output (xls/xlsx/ods are assembled in temp_dir
     *                      and copied out on close(); csv is streamed directly).
     * @param Format|null $format  null = from the extension of $path; required for php://output.
     * @throws \ValueError if the format cannot be determined
     */
    public static function create(
        string $path,
        ?Format $format = null,
        ?int $memoryBudget = null,
        ?string $tempDir = null,
        ?CsvOptions $csv = null,
    ): self {}

    /**
     * Starts a new Sheet and finishes the previous one. No interleaving in v1 [F] "File temporanei".
     *
     * @param list<float|null> $columnWidths  in "characters" (xlsx/xls unit); index 0 = column A.
     *        Must be known before the first row: xlsx writes <cols> before sheetData.
     *        [F] width conversion for ods needs font metrics.
     * @throws LimitExceeded  csv accepts only one Sheet
     */
    public function addSheet(string $name, array $columnWidths = []): SheetWriter {}

    /**
     * Finalises the Workbook (SST, styles, ZIP central directory, CFB header).
     * Must be called: the destructor of an unclosed Writer discards the partial file
     * and raises E_WARNING (never leaves a valid-looking truncated file). For csv on
     * php://output the bytes already sent cannot be recalled.
     */
    public function close(): void {}
}

final class SheetWriter
{
    /**
     * Appends one row.
     *
     * @param array<int, mixed> $values  plain values or Cell objects; keys are 0-based columns
     *        (gaps allowed: [0 => 'a', 5 => 'f']).
     * @param Style|null $style  default Style for every cell of the row that has none of its own.
     * @param int|null $at  1-based row number; null = the row after the last one written.
     *        Must be strictly greater than the last row written (gaps stay empty).
     *        Writing at arbitrary positions is Editing (future map).
     * @throws \LogicException  $at not after the last row written
     * @throws InvalidValue    int beyond ±2^53, NAN, INF, date outside 1900–9999, Error code
     *                         the target format cannot represent
     * @throws LimitExceeded   xls beyond 65,536 rows / 256 columns [F] "Limiti specifici di xls"
     * @throws MemoryBudgetExceeded
     */
    public function addRow(array $values, ?Style $style = null, ?int $at = null): void {}

    /**
     * Declares a merged range. Must be called before writing the first row of the range:
     * ods writes merges inline (covered-table-cell), so they must be known in advance.
     * @param string $range  'A1:C1'
     * @throws \LogicException if the first row of the range was already written
     */
    public function mergeCells(string $range): void {}
}

// ─────────────────────────────────────────────────────────────── Style  [F] "Perimetro degli Style"

/**
 * Immutable. Deduplicated by the Core: building the same Style twice costs one entry.
 * Placeholder attributes; the real list comes from the Style scope ticket.
 */
final class Style
{
    public function __construct(
        public readonly ?Font $font = null,
        /** '#RRGGBB'; xls maps it to the nearest palette colour. */
        public readonly ?string $fill = null,
        public readonly ?Border $border = null,
        public readonly ?HAlign $hAlign = null,
        public readonly ?VAlign $vAlign = null,
        public readonly bool $wrapText = false,
        /** Format code like '#,##0.00' or 'dd/mm/yyyy'. Locale-independent (Excel syntax). */
        public readonly ?string $numberFormat = null,
    ) {}

    /** Returns a copy with the given attributes replaced (named args, same as the constructor). */
    public function with(mixed ...$changes): self {}
}

final class Font
{
    public function __construct(
        public readonly ?string $name = null,
        public readonly ?float $size = null,
        public readonly bool $bold = false,
        public readonly bool $italic = false,
        public readonly bool $underline = false,
        public readonly ?string $color = null,
    ) {}
}

final class Border
{
    /** Same style on all four sides; per-side borders [F]. */
    public function __construct(
        public readonly BorderStyle $style = BorderStyle::Thin,
        public readonly ?string $color = null,
    ) {}
}

enum BorderStyle { case Thin; case Medium; case Thick; case Dashed; case Dotted; case Double; }
enum HAlign { case Left; case Center; case Right; case Justify; }
enum VAlign { case Top; case Center; case Bottom; }

// ─────────────────────────────────────────────────────────────── Exceptions  [F] "Modello degli errori"

/** Every exception thrown by cellstream implements this. */
interface Exception extends \Throwable {}

class ReadException extends \RuntimeException implements Exception {}
class CorruptWorkbook extends ReadException {}
class EncryptedWorkbook extends ReadException {}
class UnsupportedFormat extends \RuntimeException implements Exception {}

class WriteException extends \RuntimeException implements Exception {}
class InvalidValue extends WriteException {}
class LimitExceeded extends WriteException {}

/** The instance is unusable afterwards and must be closed; the process continues. */
class MemoryBudgetExceeded extends \RuntimeException implements Exception {}

// ─────────────────────────────────────────────────────────────── Observability

/** Native memory currently allocated by cellstream in this process, in bytes. */
function memory_usage(): int {}

/** Peak of memory_usage() since process start. */
function memory_peak_usage(): int {}
