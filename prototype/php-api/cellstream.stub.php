<?php

/**
 * PROTOTYPE — throwaway. Draft of the PHP API surface of cellstream v1.
 * Not loadable: signatures only, to read and react to.
 *
 * Markers:
 *   [Q] open question to settle in the review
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
     *                         ZIP + mimetype → ods; anything else → csv). Never trusts the extension,
     *                         because uploaded files ($_FILES tmp_name) have none.
     * @param int|null $memoryBudget  Bytes; null = INI cellstream.memory_budget (default 64M).
     * @param string|null $tempDir    null = INI cellstream.temp_dir (default sys_get_temp_dir()).
     * @param bool $rawDates   true = date-formatted numbers stay Number (serial), no Date/DateTime/Duration.
     * @param CsvOptions|null $csv  Only for csv; ignored otherwise. [Q] ignore or throw?
     *
     * @throws UnsupportedFormat  e.g. xlsb, fods, or a ZIP that is none of the above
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
     * Sheets in file order, lazily. Advancing to the next Sheet abandons the
     * rows of the previous one.
     *
     * [Q] No random access ($reader->sheet('Name')) in v1? xlsx/xls could do it,
     *     ods cannot without a full pass over content.xml.
     *
     * @return \Generator<int, Sheet>  key = 0-based sheet index
     */
    public function sheets(): \Generator {}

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
     * @param bool $skipEmptyRows  false = also yield [] for rows between data rows.
     *                             [Q] default true (like fgetcsv skipping nothing?) — csv
     *                             blank lines are rows too.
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
     * Merged ranges and column widths of this Sheet.
     * [Q] xlsx stores <mergeCells> AFTER sheetData: available only once rows()
     *     has been fully consumed. Expose them at all in reading for v1?
     *
     * @return list<string>  e.g. ['A1:C1']
     */
    public function mergedRanges(): array {}
}

/** A cell read with cells(), or a cell to write with a Formula/Style. Immutable. */
final class Cell
{
    public function __construct(
        /** The Value; for a Formula this is its Cached Result (null if missing). */
        public readonly null|string|int|float|bool|ErrorValue|\DateTimeInterface|\DateInterval $value = null,
        /** Formula text without the leading '='? [Q] / [F] "Sintassi delle Formule tra File Format" */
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
     * Must be called: the destructor of an unclosed Writer deletes the partial file
     * and raises E_WARNING. [Q] warning, or silent, or finalise anyway?
     */
    public function close(): void {}
}

final class SheetWriter
{
    /**
     * Appends one row after the last one.
     *
     * @param array<int, mixed> $values  plain values or Cell objects; keys are 0-based columns
     *        (gaps allowed: [0 => 'a', 5 => 'f']).
     * @param Style|null $style  default Style for every cell of the row that has none of its own.
     * @throws InvalidValue    int beyond ±2^53, NAN, INF, date outside 1900–9999, Error code
     *                         the target format cannot represent
     * @throws LimitExceeded   xls beyond 65,536 rows / 256 columns [F] "Limiti specifici di xls"
     * @throws MemoryBudgetExceeded
     */
    public function addRow(array $values, ?Style $style = null): void {}

    /** Appends an empty row (equivalent to addRow([])). */
    public function skipRows(int $count = 1): void {}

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
