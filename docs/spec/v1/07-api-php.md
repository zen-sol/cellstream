## 7. API PHP

([API PHP di Streaming Read e Streaming Write](https://github.com/zen-sol/cellstream/issues/12), più le decisioni di Style, csv, errori e Document Properties)

La forma di partenza è lo [stub del prototipo](https://github.com/zen-sol/cellstream/blob/prototype/php-api/prototype/php-api/cellstream.stub.php), con i segnaposto `[F]` ormai decisi. Questa sezione è la superficie della v1; il `cellstream.stub.php` vero si scrive a mano da qui, con le docblock in inglese, i generici per PHPStan e `final`, e `cargo xtask stub --check` ne confronta la forma con lo stub che genera `cargo php stubs` (§14). Tutte le classi sono `final`. I metodi che §7 chiamava generatori restituiscono un `\Iterator`: ext-php-rs non sa creare un `\Generator`; le classi concrete degli iteratori non sono API, e si comportano come un generatore: `rewind()` prima del primo `next()` non fa niente, dopo dà `InvalidUsage` ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q2, Q16).

```php
namespace CellStream;

// ── Lettura
final class Reader {
    public static function open(string $path, ?Format $format = null, ?int $memoryBudget = null,
        ?string $tempDir = null, bool $rawDates = false, ?CsvOptions $csv = null,
        #[\SensitiveParameter] ?string $password = null): self;
    public function format(): Format;
    /** @return \Iterator<int, Sheet> chiave = indice da 0 */
    public function sheets(): \Iterator;
    /** @return list<string> */
    public function sheetNames(): array;
    public function sheet(string|int $nameOrIndex): Sheet;   // InvalidUsage se non esiste
    public function firstSheet(): Sheet;
    public function activeSheet(): Sheet;   // quello aperto quando il file è stato salvato, il primo se il file non lo dice (§6)
    public function properties(): DocumentProperties;
    /** @return list<array{UnreadContent, int}> contenuti che non si leggono, tipo e numero (§6); in qualsiasi momento */
    public function unreadContents(): array;
    public function close(): void;
}
final class Sheet {
    public readonly string $name;
    public readonly int $index;
    public readonly SheetVisibility $visibility;
    public readonly SheetKind $kind;     // un foglio che non è Worksheet non ha righe (§6)
    /** @return \Iterator<int, list<mixed>> chiave = numero di riga da 1 */
    public function rows(bool $skipEmptyRows = true): \Iterator;
    /** @return \Iterator<int, list<?Cell>> null = nessuna Cell presente in quella colonna */
    public function cells(bool $skipEmptyRows = true): \Iterator;
    /** @return list<string> per esempio ['A1:C1']; solo dopo aver consumato le righe */
    public function mergedRanges(): array;
    public function frozenRows(): int;                      // dopo le righe, come mergedRanges()
    public function frozenColumns(): int;
    public function pageOrientation(): ?PageOrientation;   // null se il file non lo dice; dopo le righe
    /** @return list<?float> indice 0 = colonna A, null = larghezza di default; in qualsiasi momento */
    public function columnWidths(): array;
    /** in caratteri, 0 = colonne nascoste, null = 8,43; in qualsiasi momento */
    public function defaultColumnWidth(): ?float;
}

// ── Scrittura
final class Writer {
    public static function create(string $path, ?Format $format = null, ?int $memoryBudget = null,
        ?string $tempDir = null, StyleFidelity $styleFidelity = StyleFidelity::Approximate,
        ?DocumentProperties $properties = null, ?CsvOptions $csv = null, int $compression = 5,
        ?string $normalFont = null, ?float $normalFontSize = null,
        #[\SensitiveParameter] ?string $password = null): self;
    /** @param array<int, float>|null $columnWidths chiave = colonna da 0; null = [] */
    public function addSheet(string $name, ?array $columnWidths = null, ?float $defaultColumnWidth = null,
        SheetVisibility $visibility = SheetVisibility::Visible, bool $active = false,
        int $frozenRows = 0, int $frozenColumns = 0, ?PageOrientation $pageOrientation = null): SheetWriter;
    public function close(): void;
    public function __destruct();   // E_WARNING senza close() (§7.2)
}
final class SheetWriter {
    /** @param array<int, mixed> $values chiave = colonna da 0; valori semplici o Cell */
    public function addRow(array $values, ?Style $style = null, ?int $at = null): void;
    public function mergeCells(string $range): void;
}

// ── Editing (§9.6, Fase 12)
final class Editor {
    public static function open(string $path, ?Format $format = null, ?int $memoryBudget = null,
        ?string $tempDir = null, ?CsvOptions $csv = null, #[\SensitiveParameter] ?string $password = null): self;
    /** @return list<string> */
    public function sheetNames(): array;
    public function selectSheet(string|int $nameOrIndex): int;   // l'indice; prima: il primo foglio di lavoro visibile
    public function setCell(string $cell, mixed $value): void;                     // 'B5'; un valore o una Cell; null svuota, lo Style resta
    public function setCellAt(int $row, int $column, mixed $value): void;          // da 1
    public function setCellAtIndex(int $rowIndex, int $columnIndex, mixed $value): void;   // da 0
    public function setStyle(string $range, Style $style): void;   // solo le proprietà date
    public function clearStyle(string $range): void;
    /** @param array<int, mixed> $values come addRow */
    public function appendRow(array $values): void;
    /** @param array<int, float>|null $columnWidths come Writer::addSheet */
    public function addSheet(string $name, ?array $columnWidths = null, ?float $defaultColumnWidth = null,
        SheetVisibility $visibility = SheetVisibility::Visible, bool $active = false,
        int $frozenRows = 0, int $frozenColumns = 0, ?PageOrientation $pageOrientation = null): int;   // l'indice
    public function renameSheet(string|int $nameOrIndex, string $newName): void;
    public function removeSheet(string|int $nameOrIndex): void;
    /** @param array<int, float|null> $columnWidths chiave = colonna da 0 */
    public function setColumnWidths(array $columnWidths): void;
    public function setDefaultColumnWidth(?float $defaultColumnWidth): void;
    public function mergeCells(string $range): void;
    public function unmergeCells(string $range): void;
    public function insertRows(int $row, int $count = 1): void;                    // da 1; prima di $row
    public function deleteRows(int $row, int $count = 1): void;
    public function insertColumns(string|int $column, int $count = 1): void;       // 'C', o il numero da 1
    public function deleteColumns(string|int $column, int $count = 1): void;
    public function setProperties(DocumentProperties $properties): void;
    public function clearProperties(): void;   // in ods restano meta:printed-by e meta:print-date
    /** null = lo stesso file; chiude l'Editor anche se fallisce */
    public function save(?string $path = null, #[\SensitiveParameter] ?string $password = null, bool $removePassword = false): void;
}

// ── Conversion
/** @param string|int|null $csvSheet */
function convert(string $from, string $to, ?Format $fromFormat = null, ?Format $toFormat = null,
    bool $strict = false, bool $valuesOnly = false, mixed $csvSheet = null,
    ?int $memoryBudget = null, ?string $tempDir = null, bool $rawDates = false,
    StyleFidelity $styleFidelity = StyleFidelity::Approximate, ?DocumentProperties $properties = null,
    ?CsvOptions $fromCsv = null, ?CsvOptions $toCsv = null, int $compression = 5,
    ?string $normalFont = null, ?float $normalFontSize = null,
    #[\SensitiveParameter] ?string $fromPassword = null, #[\SensitiveParameter] ?string $toPassword = null,
    bool $removePassword = false): ConversionReport {}
final class ConversionReport {
    public readonly array $losses;           // list<Losses>
    public readonly array $unreadContents;   // list<array{UnreadContent, int}>, come unreadContents()
    public readonly bool $unreadContentsIncomplete;
    public function isEmpty(): bool;
}
final class Losses {
    public readonly LossReason $reason;
    public readonly int $count;
    public readonly array $first;            // list<Exception>, le prime 10
}

// ── Export
final class Export {
    /** @param string|int|null $sheet */
    public static function json(string $from, string $to, ?int $headerRow, mixed $sheet = null,
        bool $strict = false, bool $valuesOnly = false, ?Format $fromFormat = null, ?int $memoryBudget = null,
        ?string $tempDir = null, bool $rawDates = false, ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter] ?string $fromPassword = null, bool $removePassword = false): ConversionReport;
    // Con gli stessi argomenti: markdown; con `string|int $sheet` obbligatorio: jsonLines, xml e tsv, che in fondo ha anche `bool $escapeFormulas = false`.
    /** @param string|int $sheet */
    public static function sql(string $from, string $to, ?int $headerRow, mixed $sheet, Database $database, string $table,
        bool $strict = false, bool $valuesOnly = false, ?Format $fromFormat = null, ?int $memoryBudget = null,
        ?string $tempDir = null, bool $rawDates = false, ?CsvOptions $fromCsv = null,
        #[\SensitiveParameter] ?string $fromPassword = null, bool $removePassword = false): ConversionReport;
}
enum Database { case MySql; case PostgreSql; case Sqlite; }

// ── Valori
final class Cell {
    public readonly bool $hasFormula;   // true con $formula null = Formula non traducibile
    public readonly ?RichText $richText;   // i tratti: di una Cell letta, con $value il testo; o il $value dato qui, se è un RichText
    public function __construct(
        public readonly mixed $value = null,
        public readonly ?string $formula = null,
        public readonly ?Style $style = null,
        public readonly ?ArrayKind $arrayKind = null,   // Formula matrice (§5.2)
        public readonly ?string $arrayRange = null,     // in notazione A1, dalla Cell della Formula: 'E1:E3'
    ) {}
}
enum ArrayKind { case Dynamic; case Classic; }
final class RichText { public function __construct(public readonly array $runs) {} }   // list<string|TextRun>; letti, tutti TextRun
final class TextRun { public function __construct(public readonly string $text, public readonly ?Font $font = null) {} }
final class ErrorValue { public function __construct(public readonly string $code) {} }
final class DocumentProperties {
    public function __construct(
        public readonly ?string $title = null, public readonly ?string $subject = null,
        public readonly ?string $author = null, public readonly ?string $keywords = null,
        public readonly ?string $description = null, public readonly ?string $lastModifiedBy = null,
        public readonly ?\DateTimeInterface $created = null, public readonly ?\DateTimeInterface $modified = null,
        public readonly ?string $category = null, public readonly ?string $manager = null,
        public readonly ?string $company = null, public readonly ?string $status = null,
        public readonly array $custom = [],   // proprietà personalizzate, nome => string|int|float|bool|\DateTimeInterface|null (§5.6, §7.1)
    ) {}
}

// ── Style (readonly, argomenti con nome, with(...); null = default del File Format)
// with() ha gli stessi parametri del costruttore, tutti facoltativi: null = invariato.
// without('fill', 'indent') riporta a null le proprietà nominate (§7.2).
final class Style {
    public function __construct(
        public readonly ?Font $font = null, public readonly ?string $fill = null,
        public readonly ?Borders $borders = null,
        public readonly ?HAlign $hAlign = null, public readonly ?VAlign $vAlign = null,
        public readonly ?bool $wrapText = null, public readonly ?bool $shrinkToFit = null,
        public readonly ?int $rotation = null, public readonly ?bool $verticalText = null,
        public readonly ?bool $locked = null, public readonly ?bool $hidden = null,
        public readonly ?string $numberFormat = null, public readonly ?int $indent = null,
    ) {}
    public function with(?Font $font = null, ?string $fill = null, /* … ogni proprietà */): self;
    public function without(string ...$properties): self;
}
final class Font {
    public function __construct(
        public readonly ?string $name = null, public readonly ?float $size = null,
        public readonly ?bool $bold = null, public readonly ?bool $italic = null,
        public readonly ?Underline $underline = null, public readonly ?bool $strikethrough = null,
        public readonly ?string $color = null, public readonly ?Script $script = null,
    ) {}
    public function with(?string $name = null, ?float $size = null, /* … ogni proprietà */): self;
    public function without(string ...$properties): self;
}
final class Borders {
    public function __construct(public readonly ?Border $top = null, public readonly ?Border $right = null,
        public readonly ?Border $bottom = null, public readonly ?Border $left = null,
        public readonly ?Diagonal $diagonal = null) {}
    public static function all(BorderStyle $style, ?string $color = null): self;
    public function without(string ...$properties): self;
}
final class Border {
    public function __construct(public readonly BorderStyle $style, public readonly ?string $color = null) {}
    public function with(?BorderStyle $style = null, ?string $color = null): self;
    public function without(string ...$properties): self;
}
final class Diagonal {
    public function __construct(public readonly DiagonalDirection $direction, public readonly Border $border) {}
    public function with(?DiagonalDirection $direction = null, ?Border $border = null): self;
}

enum Format: string { case Csv = 'csv'; case Xls = 'xls'; case Xlsx = 'xlsx'; case Ods = 'ods'; }
enum SheetVisibility { case Visible; case Hidden; case VeryHidden; }
enum PageOrientation { case Portrait; case Landscape; }
enum SheetKind { case Worksheet; case Chartsheet; case DialogSheet; case MacroSheet; case VbModule; }
enum UnreadContent { case Image; case Chart; case Comment; case Macro; case PivotTable; case DataValidation; case ConditionalFormat;
    case Table; case DefinedName; }
enum LossReason { case Formula; case ErrorValue; case Style; case MergedRange; case DocumentProperties; case Sheet; case Visibility; case Character; }
enum StyleFidelity { case Approximate; case Strict; }
enum FormulaErrorReason { case Syntax; case UnavailableFunction; case ArgumentCount; case UnsupportedReference; case MissingSheet; case Unsupported; }  // §8.5
enum Underline { case None; case Single; case Double; case SingleAccounting; case DoubleAccounting; }
enum Script { case Baseline; case Superscript; case Subscript; }
enum BorderStyle { case Thin; case Medium; case Dashed; case Dotted; case Thick; case Double; case Hair;
    case MediumDashed; case DashDot; case MediumDashDot; case DashDotDot; case MediumDashDotDot; case SlantDashDot; }
enum DiagonalDirection { case Up; case Down; case Both; }
enum HAlign { case General; case Left; case Center; case Right; case Fill; case Justify; case CenterContinuous; case Distributed; }
enum VAlign { case Top; case Center; case Bottom; case Justify; case Distributed; }

// ── csv (§9.4)
enum DateOrder { case DayMonthYear; case MonthDayYear; case YearMonthDay; }
final class CsvOptions {
    public function __construct(
        public readonly ?string $delimiter = null, public readonly string $enclosure = '"',
        public readonly ?string $escape = null, public readonly string $encoding = 'UTF-8',
        public readonly string $lineEnding = "\r\n", public readonly bool $sepLine = false,
        public readonly bool $bom = false, public readonly bool $inferTypes = false,
        public readonly string $decimalSeparator = '.', public readonly bool $escapeFormulas = false,
        public readonly ?DateOrder $dateOrder = null, public readonly ?string $dateSeparator = null,
        public readonly ?string $thousandsSeparator = null,
    ) {}
}

// ── Eccezioni (§8.5) e osservabilità
interface Exception extends \Throwable { /* getSheet, getRow, getRowIndex, getColumn, getColumnIndex,
    getPart, getOffset, getCsvLine, getCsvLineIndex */ }
function memory_usage(): int {}
function memory_peak_usage(): int {}
```

### 7.1 Mappatura dei Value

| Value | Lettura → PHP | Scrittura PHP → |
|---|---|---|
| Empty | `null` | `null` |
| String | `string` | `string`, mai inferita: `"123"` e `"=A1"` restano String; una stringa che non è UTF-8 dà `InvalidValue`, anche come nome di `addSheet` ([Fase 7, 7.13a](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente) |
| String con tratti (Rich Text, §5.1) | `string`; i tratti in `Cell::$richText` | `RichText`, da solo o come valore di una `Cell`; un tratto che non è una stringa né un `TextRun` dà `\TypeError`, uno non UTF-8 `InvalidValue`, da `addRow` |
| Number | `int` se intero ed entro ±2^53, altrimenti `float` | `int` o `float`; `InvalidValue` per `int` oltre ±2^53, `NAN`, `INF` |
| Bool | `bool` | `bool` |
| Error | `ErrorValue` | `ErrorValue` |
| Date, DateTime | `DateTimeImmutable` nel fuso `date_default_timezone_get()`, ora da parete invariata (Date alle 00:00:00); un'ora che nel fuso non esiste, nel salto in avanti dell'ora legale, segue lo spostamento di PHP (le 02:30 del salto in `Europe/Rome` diventano le 03:30) ([Fase 7, 7.16 R10](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente) | qualsiasi `DateTimeInterface`: si scrive l'ora da parete, ignorando il fuso; è lo stato dell'oggetto, quindi una sottoclasse che ridefinisce `format()` non la cambia ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R8). Un `DateTimeInterface` produce sempre DateTime, mai Date; un anno fuori da 1-9999 dà `InvalidValue` (7.16 R10) |
| Duration | `DateInterval` in ore, minuti, secondi e `f`, senza giorni, come `new DateInterval('PT36H30M')`, con `invert` se negativa ([Fase 7, 7.11](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente) | `DateInterval`: un giorno vale 24 ore e i giorni di `diff()` (la proprietà `days`) contano anni e mesi; senza di essi, anni o mesi diversi da 0 danno `InvalidValue`, perché non hanno una durata fissa, come una durata oltre i microsecondi di un `i64` ([Fase 7, 7.13b](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente) |

Le stringhe degli oggetti valore (`ErrorValue::$code`, `Cell::$formula`, le stringhe di `DocumentProperties`, `Style`, `Font` e `Border`) e il `$message` di un'eccezione costruita da PHP tengono i byte così come sono, anche non UTF-8, e i getter li restituiscono uguali: il costruttore non dà mai `\TypeError` per l'encoding. Il controllo arriva quando l'oggetto si usa: `addRow` dà `InvalidValue` per un `ErrorValue`, una Formula o uno Style non UTF-8, `create` per delle `DocumentProperties`, col messaggio che nomina la proprietà (`Cell::$formula is not UTF-8`); il `$message` non si controlla mai ([Fase 7, 7.16 R9](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente).

Document Properties: in lettura le date sono `DateTimeImmutable` in UTC; in scrittura un `DateTimeInterface` vale il suo istante, `getTimestamp()`: il fuso conta e i microsecondi si scartano ([Fase 7, 7.14a](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Le proprietà personalizzate (`$custom`) sono un array nome => valore: un numero intero si legge `int` come nelle Cell, un nome come `"42"` è la chiave intera 42, come in ogni array PHP. In scrittura `null` vuol dire "non impostata" e si salta, come per `title`; un array o un altro oggetto dà `\TypeError` da `create`, un nome o un testo non UTF-8 e un `int` oltre ±2^53 `InvalidValue` (decisione dell'utente, [Fase 11, 11.4a](https://github.com/zen-sol/cellstream/issues/827)).

### 7.2 Comportamento

- **Indici e numeri**: in PHP un nome con `Index` è un indice a base 0 (`Sheet::$index`, `getRowIndex()`, `getColumnIndex()`, `getCsvLineIndex()`); un nome senza è un numero a base 1, come lo vede l'utente (la chiave di `rows()`, `at:`, `getRow()`, `getColumn()`, `getCsvLine()`). Le colonne di una riga e le chiavi di `addRow` e di `columnWidths` sono indici di array, da 0. Vale anche per i metodi futuri ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q3).
- **Opzioni** come argomenti con nome; i default vengono dagli INI `cellstream.memory_budget` (default `64M`) e `cellstream.temp_dir` (default vuoto, cioè `sys_get_temp_dir()`), entrambi `PHP_INI_ALL` e ripristinabili con `ini_restore()`. Opzioni non valide o in conflitto: `\ValueError`. `compression` è il livello di compressione di xlsx e ods, da 1 a 9 (§6): fuori da lì dà `\ValueError`, anche in csv e xls, che ignorano un livello valido, come `CsvOptions` (decisioni dell'utente, [Fase 11, 11.5g](https://github.com/zen-sol/cellstream/issues/827), [#833](https://github.com/zen-sol/cellstream/issues/833)). Le INI accettano qualsiasi stringa: il valore si valida in `Reader::open` e `Writer::create` quando l'argomento con nome manca, e il `\ValueError` nomina l'INI; una cartella che non esiste resta `IoFailure` dal Core (§10.3) (Q4). `cellstream.memory_budget` usa un sottoinsieme della notazione di `memory_limit`, letto in Rust senza `unsafe`: cifre decimali e un suffisso facoltativo `K`, `M` o `G` (anche minuscolo), con spazi ai lati; ogni altro valore (`0x…`, un segno, `-1`, un overflow) e ogni quantità sotto 1 MiB danno `\ValueError`, mai l'`InvalidUsage` del Core ([7.6](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente). `$tempDir` e un `cellstream.temp_dir` non vuoto seguono le regole di `$path` per un percorso del filesystem: un byte NUL dà `\ValueError` (che nomina l'INI quando la cartella viene da lì), un percorso fuori da `open_basedir` dà `IoFailure` dopo il warning di PHP, e un percorso che non è UTF-8 si accetta così com'è su Linux e macOS e dà `IoFailure` su Windows; l'INI si legge con `ini_get()`, che ne conserva i byte, senza `unsafe`. `sys_get_temp_dir()` è la scelta di PHP e non passa da `open_basedir` ([Fase 7, 7.16 R11](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente).
- **Password** (decisione dell'utente, [Fase 11, 11.8](https://github.com/zen-sol/cellstream/issues/827), [#32](https://github.com/zen-sol/cellstream/issues/32)): `password:` di `Reader::open` e `Writer::create` è `#[\SensitiveParameter]`: una trace mostra al suo posto un `SensitiveParameterValue`, e nessun messaggio la contiene. In scrittura un csv o un xls con una password o una password vuota danno `\ValueError`, una troppo lunga `LimitExceeded`, prima di toccare la destinazione. Le regole sono in §9.5.
- **Argomenti** (Q6): `\TypeError` per un valore che §7.1 non mappa (array, risorsa, oggetto che non è `Cell`, `RichText`, `ErrorValue`, `DateTimeInterface` o `DateInterval`) e per una chiave stringa in `addRow` o `columnWidths`; `\ValueError` per una chiave negativa e per un intervallo che non si legge in notazione A1; `LimitExceeded` per una colonna oltre la griglia del File Format; `InvalidValue` per i valori di §7.1. Le chiavi di `addRow` possono stare in qualsiasi ordine: il Binding le ordina. `\TypeError` e `\ValueError` non avvelenano. Gli argomenti scalari dichiarati si convertono come in una funzione interna di PHP, secondo il file chiamante ([Grilling della Fase 9](https://github.com/zen-sol/cellstream/issues/736), Q9, Q10, [#691](https://github.com/zen-sol/cellstream/issues/691)): il Binding legge `strict_types` del file che chiama (`ExecuteData::previous()` e il flag `StrictTypes`); in modalità coercitiva valgono le regole di PHP per le funzioni interne, compresi i tipi unione (`int|string` di `sheet()`) e nullable, e con `strict_types=1` resta il `\TypeError`, con l'eccezione di un `int` per un `float`, come `Font::$size`. Un'eccezione alle regole di PHP: un `null` passato a un argomento scalare non nullable dà il `\TypeError` anche in modalità coercitiva, dove una funzione interna di PHP 8 lo converte con un `E_DEPRECATED` (è il comportamento di PHP 9; il Binding non lo converte, e ext-php-rs lo rifiuta da sé sui parametri con un default), e l'oracolo lo esclude (decisione dell'utente, 2026-12-16). La conversione non tocca i valori dentro gli array: un `"7"` in `addRow` resta String. Le regole non si elencano qui: l'oracolo è un test PHPUnit che confronta ogni caso con una funzione interna di PHP con un parametro dello stesso tipo, su PHP 8.3 e 8.5. Una chiave oltre 65.535, l'ultima colonna dell'API, dà `LimitExceeded` dal Binding; una larghezza di `columnWidths` è un `int` o un `float`, altrimenti `\TypeError`. ext-php-rs scrive nello stub solo un default che è un'espressione Rust del tipo dell'argomento: `columnWidths` è `?array` con `null`, che vale `[]` ([Fase 7, 7.13c](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente).
- **Proprietà `readonly`** ([Grilling della Fase 9](https://github.com/zen-sol/cellstream/issues/736), Q11, [#468](https://github.com/zen-sol/cellstream/issues/468)): assegnare un valore di qualsiasi tipo, `++`/`--` su un `int` o un `float` e gli operatori composti (`+=`, `.=` e gli altri) su una proprietà di una classe del Binding lanciano l'`\Error` col messaggio che PHP dà per una proprietà `readonly` (`Cannot modify readonly property CellStream\Cell::$value`), e la proprietà non cambia; un operatore composto che PHP rifiuta per il tipo del valore (`$style->font += 1`) dà prima il suo `\TypeError`, come in una classe PHP. Ogni proprietà ha un setter che lancia l'`\Error` (senza patch a ext-php-rs), e il getter ritorna un `Readonly<T>` che accetta ogni valore assegnato, perché ext-php-rs converte il valore col tipo del getter prima di chiamare il setter e altrimenti lancerebbe il suo `\Exception` "Unable to convert property value into required type." (decisione dell'utente, 2026-12-16, B1). L'oracolo è un test PHPUnit contro una classe PHP con una proprietà `readonly` (`tests/ReadonlyTest.php`), per ogni proprietà delle classi del Binding. Limiti di ext-php-rs, che non dà un puntatore alle proprietà di una classe Rust ([#746](https://github.com/zen-sol/cellstream/issues/746)): `unset` lancia l'`\Error` `Cannot unset property CellStream\Style::$fill`, senza `readonly`; un riferimento `&` e un `foreach` per riferimento danno la Notice `Indirect modification of overloaded property … has no effect` e non cambiano la proprietà; la scrittura di un elemento (`$cell->value[] = 1`, `$cell->value['k'] = 1`) dà la stessa Notice e non cambia la proprietà; `++`/`--` su un valore che non è un `int` né un `float` danno prima l'errore o l'avviso dell'operatore, perché PHP applica l'operatore prima di chiamare il setter: un oggetto o un enum (`$style->font++`) dà il `\TypeError` `Cannot increment CellStream\Font`, una stringa, un bool o `null` danno la Deprecated o la Warning di PHP (`Decrement on type null has no effect`) e poi l'`\Error` ([9.7](https://github.com/zen-sol/cellstream/issues/738), decisione dell'utente, 2026-12-20). Lo stub le dichiara `readonly` come ora; cargo-php toglie `readonly` a una proprietà con un setter, e `cargo xtask stub --check` considera `readonly` ogni proprietà d'istanza dello stub generato (§14).
- **`without()`** ([Fase 11, 11.4d](https://github.com/zen-sol/cellstream/issues/827), [#469](https://github.com/zen-sol/cellstream/issues/469), decisioni dell'utente): su `Style`, `Font`, `Borders` e `Border` dà una copia con le proprietà nominate a `null`; un nome sconosciuto dà `\ValueError`, e così `style` di `Border`, che non può essere `null`, con un messaggio che lo dice. Un argomento con nome (`without(property: 'color')`, `without(color: true)`) dà `\ArgumentCountError`, col messaggio delle funzioni variadiche di PHP come `array_merge` (`CellStream\Border::without() does not accept unknown named parameters`): ext-php-rs lo scarterebbe in silenzio. `Diagonal` non ha `without()`, perché ha solo proprietà obbligatorie: un bordo o la diagonale si tolgono con `$borders->without('top')`.
- **Oggetti valore** (`Cell`, `RichText`, `TextRun`, `ErrorValue`, `DocumentProperties`, `Style`, `Font`, `Borders`, `Border`) sono dati puri: il costruttore non valida, e il Core controlla il valore quando lo scrive (lo Style alla prima `addRow` che lo usa, un codice di `ErrorValue` sconosciuto con `InvalidValue`). Fa eccezione `CsvOptions`, che dà `\ValueError` all'apertura (§9.4) (Q7): il costruttore tiene ogni stringa così com'è, anche non UTF-8, e `open`/`create` la convertono nelle opzioni del Core e chiamano la validazione pubblica del Core (`CsvOptions::validate_read`/`validate_write`), mappando `Usage` in `\ValueError` col messaggio del Core. Il Binding controlla da sé solo ciò che il Core riceve già tipato: `delimiter`, `enclosure`, `escape` e `decimalSeparator` di un byte (`CsvOptions::$delimiter must be one ASCII character, 2 bytes given`), un byte non ASCII lo rifiuta il Core; `lineEnding` `"\r\n"`, `"\n"` o `"\r"`, controllato solo in scrittura; `dateOrder` e `dateSeparator` dati insieme, `dateSeparator` di un byte e `thousandsSeparator` di un carattere UTF-8, controllati solo in lettura ([#323](https://github.com/zen-sol/cellstream/issues/323)); un'etichetta di `encoding` non UTF-8 resta sconosciuta al Core ([Fase 7](https://github.com/zen-sol/cellstream/issues/471), 7.7c).
- **Riconoscimento del formato in lettura** dal contenuto, mai dall'estensione: CFB → xls, ZIP con `[Content_Types].xml` → xlsx/xlsm, ZIP con `mimetype` → ods, con i nomi confrontati come in §9.1. Uno ZIP si riconosce solo da `PK\x03\x04` (local file header) o `PK\x05\x06` (end of central directory di uno ZIP vuoto) all'inizio del file: uno ZIP preceduto da altri byte, come un eseguibile autoestraente, è `UnsupportedFormat` ([8.17a](https://github.com/zen-sol/cellstream/issues/523), decisione dell'utente). Altro → `UnsupportedFormat`, anche un ZIP vuoto o senza nessuna delle due parti; un ZIP la cui central directory non si legge dà gli errori della lettura degli xlsx (`Corrupt`, o `Io` dalla sorgente) ([#296](https://github.com/zen-sol/cellstream/issues/296)). Un CFB con lo stream `EncryptionInfo` nello storage radice è un xlsx cifrato ([MS-OFFCRYPTO] 2.3.4), e se non si apre (§9.5) dà `Encrypted` prima del confronto con il formato dichiarato; un CFB che non si riesce a leggere dà `Corrupt`. Il csv va sempre dichiarato con `format: Format::Csv`. Un `format` dichiarato diverso dal contenuto dà `InvalidUsage`, lo `Usage` del Core: l'opzione da sola è valida, è il file che non la rispetta ([Fase 7, 7.10](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Un `$path` non seekable (per esempio `php://stdin`) passa da `spool` in `tempDir`.
- **`$path`**: un percorso del filesystem passa dall'output su percorso del Core (file fratello e rinomina, §10.4) e da `open_path`; ogni altro URL (`php://output`, `php://stdin`, `data://`, `php://filter/…`) passa dallo strato degli stream di PHP, e `close()` chiude lo stream PHP, così un filtro di scrittura emette la sua coda, una volta sola come con `fclose()` ([Fase 7, 7.15](https://github.com/zen-sol/cellstream/issues/471)). Base64 senza API dedicata: `Reader::open('data://application/octet-stream;base64,' . $b64)` in lettura; in scrittura `php://filter/write=convert.base64-encode/resource=…`, oppure `ob_start()`, `php://output` e `base64_encode(ob_get_clean())`. `php://memory` e `php://temp` come `$path` non servono: lo stream lo apre il Binding e l'utente non lo raggiunge ([#460](https://github.com/zen-sol/cellstream/issues/460)). `$path` è un URL quando comincia con `scheme://` e lo schema ha almeno due caratteri, così `C:\x` e `C:/x` restano percorsi su Windows; con `file://` (in qualsiasi caso, come lo schema per PHP) il resto è un percorso, con la regola di PHP: `file://localhost/` si toglie fino alla `/` (`localhost` in qualsiasi caso), un host diverso, cioè un testo dopo `file://` che non comincia con `/`, dà `IoFailure`, e le `/` in più davanti al percorso valgono una sola ([8.17k](https://github.com/zen-sol/cellstream/issues/523), decisione dell'utente); su Windows il Binding fa quello che fa `fopen` con lo stesso URL: un `:` come secondo carattere del percorso è una lettera di unità, che non ha la `/` davanti e non è un host (`file://C:/x` vale `C:/x`), `C|` non è una lettera di unità e un UNC (`\\host\share`) non si scrive come URL `file://`; i casi provati con PHP 8.3 e 8.5 NTS sono nella tabella sotto ([24.8](https://github.com/zen-sol/cellstream/issues/757), [#514](https://github.com/zen-sol/cellstream/issues/514), decisione dell'utente); un percorso relativo, anche di `$tempDir` e di `cellstream.temp_dir`, si risolve nella cartella corrente di PHP, come per `fopen()`: in una build ZTS ogni thread ha la sua, che `chdir()` cambia senza toccare quella del processo ([Fase 12, 12.14](https://github.com/zen-sol/cellstream/issues/889), decisione dell'utente, 2026-12-31). Un `$path` con un byte NUL dà `\ValueError`, come `fopen()`; un `$path` che non è UTF-8 si accetta così com'è, perché su Linux e macOS un percorso è fatto di byte, mentre su Windows, dove PHP vuole UTF-8, dà `IoFailure` ([Fase 7, 7.9](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente). Prima di `open_path` e `create_path` il Binding chiama `php_check_open_basedir`: un percorso fuori da `open_basedir` dà `IoFailure`, con il warning di PHP come per `fopen` (Q5).

  | `$path` su Windows | Percorso | `fopen` |
  |---|---|---|
  | `file:///C:/x`, `file:///c:/x`, `file:////C:/x` | `C:/x`, `c:/x` | apre il file |
  | `file:///C:\x` | `C:\x` | apre il file |
  | `file://C:/x` | `C:/x` | apre il file |
  | `file://localhost/C:/x`, `file://LOCALHOST//C:/x` | `C:/x` | apre il file |
  | `file:///C\|/x`, `file://localhost/C\|/x` | `/C\|/x` | non trova il file |
  | `file:////host/share/x`, `file:///\\host\share\x` | `/host/share/x`, `/\\host\share\x` | non trova il file |
  | `file://C\|/x`, `file://host/share/x`, `file://\\host\share\x` | nessuno | host remoto: `IoFailure` |
- **Formato in scrittura** dall'estensione di `$path` (`.csv`, `.xls`, `.xlsx`, `.ods`), senza distinguere maiuscole e minuscole (`.XLSX` vale `.xlsx`), anche per un URL; con `php://output` o un'estensione diversa va dichiarato, altrimenti `\ValueError`. Un `$format` dichiarato vince sempre sull'estensione: `create('a.csv', format: Format::Xlsx)` scrive un xlsx ([Fase 7, 7.16 R10](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente).
- **Righe**: la chiave è il numero di riga del file, da 1. La riga è una lista densa indicizzata da 0 (colonna A), senza gli Empty finali. Con `skipEmptyRows: false` arriva `[]` per le righe mancanti fra due righe presenti.
- **`rows()` e `cells()`** vedono righe diverse quando ci sono Cell vuote con Style (§9.0): per `rows()` una riga di sole Cell vuote è vuota, per `cells()` no.
- **Font Normal** (decisione dell'utente, [Fase 11, 11.3c](https://github.com/zen-sol/cellstream/issues/827), [#39](https://github.com/zen-sol/cellstream/issues/39)): `Writer::create(..., normalFont: 'Verdana', normalFontSize: 10.0)`, con le regole di §5.4; quello che manca vale il default del formato. Un nome non UTF-8 dà `InvalidValue`, un font che il formato rifiuta in uno Style lo stesso errore (`InvalidValue`, `LimitExceeded`), non `\ValueError`; il csv ignora i due argomenti senza controllarli. In `convert()` quello che manca, se l'altro è dato, è della sorgente (§6, decisione dell'utente, [Fase 11, 11.11 R5](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27).
- **Larghezza di default dello Sheet** (decisione dell'utente, [Fase 11, 11.3d](https://github.com/zen-sol/cellstream/issues/827), [#175](https://github.com/zen-sol/cellstream/issues/175)): `Sheet::defaultColumnWidth()` la legge, `addSheet(..., defaultColumnWidth: 12.0)` la scrive, con le regole di §5.4: null è l'8,43 di Excel, una larghezza fuori da 0..255 dà `InvalidValue` e non avvelena.
- **Visibilità dello Sheet** (**Decisione dell'utente** ([Fase 11, 11.7a](https://github.com/zen-sol/cellstream/issues/827), [#473](https://github.com/zen-sol/cellstream/issues/473), 2026-12-25)): `addSheet(..., visibility: SheetVisibility::Hidden)`, default `Visible`, con le regole di §9.0: senza nessuno Sheet visibile `close()` dà `InvalidUsage`.
- **Sheet attivo in scrittura** (decisione dell'utente, [Fase 11, 11.12a](https://github.com/zen-sol/cellstream/issues/827), [#831](https://github.com/zen-sol/cellstream/issues/831), 2026-12-26): `addSheet(..., active: true)`, default `false`, con le regole di §9.0: un secondo Sheet attivo, o uno attivo e nascosto, dà `InvalidUsage` da `addSheet`, e il Writer resta usabile.
- **Riquadri bloccati** (decisione dell'utente, [Fase 11, 11.12b](https://github.com/zen-sol/cellstream/issues/827), [#832](https://github.com/zen-sol/cellstream/issues/832), 2026-12-26): `addSheet(..., frozenRows: 1, frozenColumns: 2)`, default 0, li scrive, un numero negativo dà `\ValueError` e uno che non lascia niente da scorrere `LimitExceeded` (§9.0); `Sheet::frozenRows()` e `Sheet::frozenColumns()` li leggono dopo l'ultima riga, come `mergedRanges()`.
- **Orientamento di stampa** (decisione dell'utente, [Fase 11, 11.12d](https://github.com/zen-sol/cellstream/issues/827), [#832](https://github.com/zen-sol/cellstream/issues/832), 2026-12-26): `addSheet(..., pageOrientation: PageOrientation::Landscape)`, default `null`, lo scrive su A4 (§9.0); `Sheet::pageOrientation()` lo legge dopo l'ultima riga, come `mergedRanges()`, e dà `null` se il file non lo dice.
- **Uno Sheet alla volta**: aprirne un altro invalida l'iterazione in corso (`InvalidUsage` se la si riprende). Un `Sheet` si itera una volta sola. `firstSheet()` è lo Sheet di indice 0 qualunque sia il suo `SheetKind`: su un Workbook che comincia con un chartsheet dà uno Sheet `Chartsheet` senza righe ([Fase 9, 9.9 R8](https://github.com/zen-sol/cellstream/issues/738), decisione dell'utente). Si apre uno Sheet con `sheet()`, `firstSheet()`, `activeSheet()` e a ogni passo di `sheets()`, che chiamano subito `select_sheet` del Core: i suoi errori escono da lì, e uno Sheet ottenuto prima di un altro non si legge più, nemmeno se non era mai partito: come in un generatore, `rows()` di uno Sheet scaduto non lancia, l'`InvalidUsage` arriva al primo passo; una seconda chiamata a `rows()` o `cells()` sullo stesso Sheet lancia subito. `columnWidths()`, `mergedRanges()`, `frozenRows()`, `frozenColumns()` e `pageOrientation()` di uno Sheet scaduto lanciano subito `InvalidUsage`, perché il Core risponde solo per lo Sheet scelto per ultimo ([Fase 7, 7.12](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Dopo `close()` del Reader il passo successivo dà `InvalidUsage`. `sheet()` abbina i nomi con la regola del Core (§6), che gli dà anche `$index`; un nome che non è UTF-8 si converte con le sostituzioni di `from_utf8_lossy` prima del confronto, e di solito non trova nessuno Sheet (7.16 R10); un indice negativo dà `InvalidUsage` come uno oltre la fine. ext-php-rs non dichiara tipi unione né `\Iterator` come tipo restituito: lo stub ha `sheet(mixed $nameOrIndex)` con `@param string|int` (un altro tipo si converte come per un `string|int` di una funzione interna, o dà `\TypeError`, §7.2 Argomenti) e `sheets()` restituisce la sua classe concreta con `@return \Iterator<int, Sheet>` ([Fase 7, 7.11](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente).
- **Scrittura**: un solo Sheet aperto, `addSheet()` chiude il precedente; i metodi di un `SheetWriter` chiuso danno `InvalidUsage`. `at:` è il numero di riga da 1, strettamente crescente, altrimenti `InvalidUsage`; sotto 1 dà `\ValueError`, oltre 2^32 (l'ultima riga dell'API) `LimitExceeded` ([Fase 7, 7.13c](https://github.com/zen-sol/cellstream/issues/471), decisioni dell'utente); senza `at:` la riga è quella dopo l'ultima scritta nello Sheet, la 1 per la prima, come nello stub del prototipo; dopo la riga 4.294.967.296, l'ultima dell'API, un `addRow` senza `at:` dà `LimitExceeded` dal Binding, non l'`InvalidUsage` del Core ([Fase 7, 7.16](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Lo Style di riga vale per le Cell che non ne hanno uno proprio. `Cell(null, style: ...)` scrive una Cell vuota con Style. `mergeCells` legge la notazione A1 con `FromStr` di `CellRange` nel Core: `A1:C2` o `A1`, lettere maiuscole o minuscole, numeri senza zeri iniziali, niente `$` né nome di Sheet; altro, anche un testo che non è UTF-8 (7.16 R10), o una prima Cell dopo l'ultima, è `Usage` dal Core e `\ValueError` dal Binding; una colonna oltre 65.536 o una riga oltre 2^32, le ultime dell'API, `LimitExceeded`. Una sola Cell, una sovrapposizione o un intervallo fuori dalla griglia del File Format restano `LimitExceeded` di `merge_cells` (§5.5) ([Fase 7, 7.14d](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente).
- **Formule matrice** ([#176](https://github.com/zen-sol/cellstream/issues/176); [#792](https://github.com/zen-sol/cellstream/issues/792) 10.7b, decisioni dell'utente): `$sheet->addRow([4 => new Cell(1, '=SORT(A1:A3)', arrayKind: ArrayKind::Dynamic)])` scrive in E1 una Formula che Excel espande; senza `arrayKind` Excel mostra `=@SORT(A1:A3)`, con un solo valore. Il costruttore non controlla niente; `addRow` legge `$arrayRange` come `mergeCells`: un testo che non è notazione A1, anche non UTF-8, è `\ValueError`, una colonna o una riga oltre le ultime dell'API `LimitExceeded`, anche in csv. Un `$arrayKind` senza Formula e un `$arrayRange` senza `$arrayKind` danno `InvalidUsage`, un intervallo che comincia da un'altra Cell `InvalidValue`, uno fuori dalla griglia del File Format `LimitExceeded`. Una `Cell` letta con `$hasFormula` vero e `$formula` nullo si riscrive col solo valore, senza guardare tipo e intervallo (§5.2).
- **`close()` è obbligatorio.** Un Writer distrutto senza `close()` scarta il file parziale ed emette `E_WARNING` da `__destruct()`, che gira mentre lo script è vivo, anche con `exit()`; dopo un errore fatale resta solo il `Drop`, che scarta in silenzio (Q17). Con un csv su `php://output` i byte già inviati restano.
- **Conversion** ([Fase 11, 11.7d](https://github.com/zen-sol/cellstream/issues/827), [#473](https://github.com/zen-sol/cellstream/issues/473)): `CellStream\convert` è `convert_path` di §6, con le opzioni di `Reader::open`, di `Writer::create` e di `ConvertOptions` come argomenti con nome (**Decisione dell'utente** (11.7, pre-volo, 2026-12-24)), e le controlla come loro; un `$csvSheet` si legge come quello di `sheet()`, e se `$to` non è un csv si ignora. **Decisione dell'utente** (11.7d, 2026-12-26): `$fromFormat` e `$fromCsv` valgono per il file di partenza, `$toFormat` e `$toCsv` per quello di arrivo, e ogni altra opzione comune una volta per tutti e due; ognuna delle prime 10 perdite di `Losses::$first` è l'eccezione che darebbe `strict: true`, non lanciata; `$from` e `$to` sono solo file (un percorso o `file://`), e un altro URL come `php://output` è un `\ValueError`: per mandare il file al browser si converte in un file temporaneo e si usa `readfile()`. **Decisione dell'utente** (11.8h, 2026-12-26): `$fromPassword` è la password di `$from` e `$toPassword` quella di `$to`, con le regole di `password:` di `Reader::open` e `Writer::create`; un `$from` con password vuole `$toPassword` o `removePassword: true`, altrimenti `InvalidUsage` (§9.5). `$toPassword` e `removePassword: true` insieme sono un `\ValueError`; `removePassword: true` si ignora per un `$from` senza password.
- **Export** ([Fase 11, 11.10f](https://github.com/zen-sol/cellstream/issues/827), [#645](https://github.com/zen-sol/cellstream/issues/645)): i metodi statici di `CellStream\Export` sono le funzioni di `export` di §6, una per formato, e danno il `ConversionReport` di `convert`. `$headerRow` non ha un default: è il numero della riga d'intestazione, da 1, o `null`; sotto 1 è un `\ValueError`, oltre l'ultima riga dell'API `LimitExceeded`, come `at:`. `$sheet` si legge come quello di `sheet()`: facoltativo in `json` e `markdown`, dove `null` vuol dire tutti i fogli di lavoro, obbligatorio negli altri; in `sql` lo sono anche il `Database` e il nome della tabella (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), pre-volo, 2026-12-26)). Le opzioni hanno i nomi, i default e i controlli di quelle di `convert`: `$fromFormat`, `$fromCsv` e `$fromPassword` valgono per il file di partenza, l'unico che è un File Format; senza `removePassword: true` un `$from` con password è `InvalidUsage`. `$from` e `$to` sono solo file, come in `convert`. Una `$table` non UTF-8 è `InvalidValue`. `Export` non si istanzia.
- **`pcntl_fork`** (decisione dell'utente, [Fase 11, 11.5f](https://github.com/zen-sol/cellstream/issues/827), [#563](https://github.com/zen-sol/cellstream/issues/563)): un Writer si usa nel processo che l'ha creato (§6). Un figlio che usa quello del padre riceve `IoFailure`, a una delle `addRow` o a `close()`, con la causa e il rimedio nel messaggio; il padre continua a scrivere e chiude, anche se il figlio è già finito. Il figlio che finisce senza usarlo non emette l'`E_WARNING` di un Writer distrutto senza `close()`, perché il file resta al padre e non si perde nulla (decisione dell'utente, 2026-12-26, [#845](https://github.com/zen-sol/cellstream/issues/845)).
- **Dopo `close()`** (Q8): un secondo `close()` non fa niente; ogni altro metodo dà `InvalidUsage`. `addSheet`, `addRow` e `mergeCells` controllano il Writer prima degli argomenti che il Binding legge da sé (un valore o una chiave di un array, una stringa non UTF-8, `at:`, la notazione A1): su un Writer chiuso o avvelenato danno `InvalidUsage`, con l'errore che ha avvelenato in `getPrevious()` (§8.5), mai il `\TypeError`, il `\ValueError`, il `LimitExceeded` o l'`InvalidValue` dell'argomento ([Fase 7, 7.16](https://github.com/zen-sol/cellstream/issues/471)). Un Reader distrutto senza `close()` chiude in silenzio. `Reader` e `Writer` nascono solo da `open` e `create`: `new` lancia l'`\Exception` di ext-php-rs ("You cannot instantiate this class from PHP.") ([Fase 7, 7.10](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Lo stesso vale per `Sheet`, `SheetWriter` e le classi degli iteratori `Rows` e `Sheets`, che nascono solo dai loro metodi. `Rows` e `Sheets` sono classi pubbliche dello stub, perché `rows()`, `cells()` e `sheets()` le dichiarano come tipo restituito, ma restano `@internal`: l'API promette solo un `\Iterator` ([Fase 7, 7.16 R10](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Un `close()` del Writer che fallisce avvelena e libera comunque tutto: buffer, temporanei e file fratello (§10.4).
- **Style**: il Binding tiene solo l'ultimo oggetto `Style` visto col suo `StyleId`, così la cache non cresce con le righe; ogni altro oggetto passa da `Style::write` e `add_style`, che deduplica: due `Style` uguali, distinti o visti di nuovo dopo un altro, hanno lo stesso `StyleId` ([Fase 8, 8.17 R86](https://github.com/zen-sol/cellstream/issues/523), decisione dell'utente). Con `StyleFidelity::Strict` l'errore arriva ogni volta che il Binding vede l'oggetto, anche come Style di una riga senza Cell; il Binding registra gli Style di una riga dopo averne controllato chiavi e valori, e uno Style che fallisce non diventa l'ultimo visto, così fallisce di nuovo. Un colore di `Style`, `Font` e `Border` è esadecimale da 3 o 6 cifre (`#F00` vale `#FF0000`), maiuscole o minuscole, con o senza `#`; altro dà `InvalidValue` alla registrazione, come una `rotation` fuori da un `i16` ([Fase 7, 7.14c](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). In lettura, una cache per Reader dà lo stesso oggetto `Style` per lo stesso `StyleId` (`===`), fino a `close()` (Q9). Decisione dell'utente ([Fase 7, 7.12b](https://github.com/zen-sol/cellstream/issues/471)): lo Style di una Cell letta tiene solo ciò che differisce dal default del Workbook (§5.3), e ogni proprietà assente è `null`: `Cell::$style` è `null` per lo Style di default, `Style::$font` e `Style::$borders` per un Font o dei Borders senza proprietà.
- **Editor** (**decisione dell'utente**, [Fase 12, 12.0c](https://github.com/zen-sol/cellstream/issues/889), D21; 12.4a): il comportamento è in §9.6.
  - `open` e `save` accettano gli URL come `Reader::open` e `Writer::create`: `save('php://output')` manda il file al browser. `save()` senza percorso torna sul file di `open`, anche dopo un `chdir()`; su un file aperto da un URL è `InvalidUsage`.
  - Per la regola di §9.6 che un errore non tocca la destinazione (12.4a), verso un URL il Workbook si completa prima in un file temporaneo cifrato (§10.3) e poi si copia: se `save` rifiuta una modifica non è partito nessun byte, e l'URL può essere quello del file aperto, che aprire in scrittura svuoterebbe. L'estensione dell'URL si controlla come quella di un percorso (§9.6).
  - `setCell` legge la Cell come `mergeCells` e ne vuole una sola: un intervallo di più Cell è `\ValueError`, mentre uno di una Cell sola, come `A1:A1`, vale quella Cell, come in `setStyle` (**decisione dell'utente**, 12.4f). In `setCellAt` un numero sotto 1 e in `setCellAtIndex` un indice negativo sono `\ValueError`; oltre la griglia è `LimitExceeded`.
  - `save` chiude l'`Editor` anche quando fallisce, pure per un argomento sbagliato: dopo, ogni metodo, anche un secondo `save`, dà `InvalidUsage`, con l'errore della scrittura in `getPrevious()`. Come nel Writer, l'`Editor` chiuso o avvelenato si controlla prima degli argomenti. `password` e `removePassword: true` insieme sono `\ValueError`, come una password vuota.
  - Un `Editor` distrutto con modifiche non salvate le scarta ed emette `E_WARNING`, come il Writer, quindi in silenzio nel figlio di un `fork`; senza modifiche non dice niente. È una modifica ogni chiamata riuscita dei metodi che cambiano il file, non `selectSheet`.
  - **Sheet, larghezze, unioni e Document Properties** (**decisione dell'utente**, 12.8, E2, 2026-12-29): i metodi hanno i nomi di §6 in camelCase: `addSheet`, `renameSheet`, `removeSheet`, `setColumnWidths`, `setDefaultColumnWidth`, `mergeCells`, `unmergeCells`, `setProperties` e `clearProperties`. `addSheet` ha gli argomenti di `Writer::addSheet`, e `setColumnWidths` i suoi indici di colonna, da 0; `null` riporta una colonna alla larghezza di default dello Sheet. `addSheet` e `selectSheet` restituiscono l'indice dello Sheet, come in Rust (**decisione dell'utente**, 12.8h, 2026-12-30).
  - **Righe e colonne** (**decisione dell'utente**, 12.9, F1): `insertRows`, `deleteRows`, `insertColumns` e `deleteColumns`, con la riga da 1 e la colonna come lettera (`'C'`) o numero da 1. Come in `setCellAt`, un numero sotto 1 è `\ValueError`, e così un `$count` negativo; 0 non fa niente, e oltre la griglia è `LimitExceeded`.
- **Osservabilità**: `memory_usage()` e `memory_peak_usage()` riportano la memoria nativa di cellstream in tutto il processo (contatore globale, §10.1): tutto ciò che alloca l'estensione, cioè Core, Binding ed ext-php-rs (Q11).

### 7.3 Requisiti del Binding

([Panic ed eccezioni PHP con ext-php-rs 0.16](https://github.com/zen-sol/cellstream/issues/23))

- ext-php-rs 0.16.x a versione bloccata (`=0.16.5`); **solo handler generati dalle macro**, nessun `extern "C"` scritto a mano. Fanno eccezione le due che ext-php-rs chiede come puntatore per le INI (7.6): il MINIT in `ini.rs`, che registra la tabella dentro `catch_unwind`, e un `on_modify` che accetta ogni valore, senza il quale PHP rifiuta `ini_restore()` a runtime; entrambe sono `fn` safe, senza `unsafe`.
- `panic = "unwind"` obbligatorio, con `compile_error!` sotto `cfg(not(panic = "unwind"))`. Un panic diventa `\Error` ("Rust panic: …") e avvelena l'oggetto. Il test PHPUnit del panic usa la feature cargo `test-hooks`, mai attiva nei binari rilasciati e assente dallo stub, che aggiunge `CellStream\Internal\panic()` e un panic su un Writer aperto (Q12).
- **Eccezioni**: un `#[php_class]` sostituisce `create_object` senza chiamare quello di `\RuntimeException`, quindi `getFile()` sarebbe vuoto, `getLine()` 0 e la trace vuota (ext-php-rs #203). Le eccezioni restano `#[php_class]` `final` con i getter generati dalle macro, e il Binding riempie `file`, `line` e `trace` come `zend_default_exception_new`: file, riga e trace con la funzione PHP `debug_backtrace()` (file e riga dal primo frame che ha un file, come `zend_get_executed_filename` e `zend_get_executed_lineno`, che non servono più: un frame chiamato da una funzione interna come `array_map()` non ha file; senza frame, `[no active file]` e 0) chiamata con l'API di ext-php-rs, perché `zend_fetch_debug_backtrace` sta in un header che ext-php-rs non include e bindgen non la può generare (7.1); sia quando le lancia sia nel `__construct` chiamato da PHP, dove la trace perde il frame del costruttore come quella di un `new \RuntimeException`; le proprietà private di `\Exception` si scrivono con `zend_update_property` e lo scope di `\Exception`. La conversione di un errore del Core nell'eccezione (classe da `ErrorKind`, posizione, `previous` dell'avvelenato) arriva con la prima chiamata al Core, `Reader::open` (7.10, decisione dell'utente); `final` evita anche le sottoclassi PHP, che ext-php-rs crea con la classe sbagliata (#827) (Q13).
- **Stream PHP**: ext-php-rs non espone le funzioni di I/O degli stream né `php_check_open_basedir`. Si aggiungono ai bindings con `EXT_PHP_RS_ALLOWED_BINDINGS` in `.cargo/config.toml`, insieme a `zend_update_property` per le proprietà delle eccezioni (le INI non ne hanno bisogno: si leggono con `ini_get()` e `ExecutorGlobals::ini_values()`). Nel Binding l'`unsafe` resta solo dove ext-php-rs e PHP non danno un'alternativa safe, ognuno con il suo `// SAFETY:`: le funzioni degli stream e `php_check_open_basedir` in `stream.rs`; in `exception.rs` le classi SPL cercate nella `class_table` all'avvio, il frame del `__construct` in corso e `zend_update_property`; l'allocatore che conta la memoria in `memory.rs` (`GlobalAlloc` è un trait `unsafe`); in `dates.rs` l'ora da parete di `DateTime` e `DateTimeImmutable` letta dal loro `timelib_time` (l'inizio di `php_date_obj` in `php_date.h`, che ext-php-rs non lega, ricopiato come struct `#[repr(C)]`), con `format()` per ogni altro caso. Qui un'alternativa safe c'è, `format()`, ma costa una chiamata PHP per data, circa 350 ns, e la scrittura csv di M restava sopra `fputcsv` anche senza ogni altro costo safe ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R8, decisione dell'utente). Si potrebbero togliere quelli degli stream chiamando `fopen()`, `fread()` e le altre con `ZendCallable`, ma non è stato fatto: costerebbe una chiamata PHP e una copia per ogni blocco e cambierebbe la chiusura a fine richiesta ([Fase 7, 7.16](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). bindgen ignora in silenzio un nome che non trova: `bindings.rs` fissa ogni binding aggiunto con la sua firma, così uno mancante o cambiato ferma la build. Le build debug di PHP cambiano la firma di quelle funzioni: solo build non debug, con un `assert!` in un `const` su `ext_php_rs::PHP_DEBUG` (il cfg `php_debug` vale solo dentro ext-php-rs, quindi niente `compile_error!`) (Q18).
- Lo stato di Reader e Writer sta negli oggetti `#[php_class]`, non sullo stack degli handler: il bailout di PHP salta i `Drop` su Linux e macOS, mentre `free_obj` li esegue sempre allo shutdown.
- Il Binding non emette mai `E_ERROR`. Gli unici `E_WARNING` sono il Writer distrutto senza `close()`, l'`Editor` distrutto con modifiche non salvate e il panic in `Drop` (di ext-php-rs).
- `#[global_allocator]` che avvolge `System` con contatori atomici, per `memory_usage()`.
- Su Windows serve una Rust nightly fissata (vectorcall); il Core resta su stable. `cargo php stubs` gira solo su Linux.
- **Ambiente di sviluppo** (Q1): `scripts/check` esclude `cellstream-php` da clippy, test e doc, anche su Linux; un passo `php` gira in WSL (Ubuntu 24.04, PHP 8.3 e 8.5 NTS, composer, clang) con build, clippy, il caricamento dell'estensione (`extension_loaded("cellstream")`), PHPUnit, PHPStan, PER-CS e il controllo dello stub, e si salta quando una PR non tocca né il Core né il Binding. Il passo e il ciclo TDD usano lo stesso `scripts/php`, che copia con `rsync` l'albero di lavoro, non il HEAD committato: `scripts/check` gira prima del commit e `scripts/merge` si fida dell'albero che è passato (7.1). L'estensione si chiama `cellstream`, come gli asset di PIE (§13), non come il crate. Su Windows, dopo il passo `php` e con la stessa condizione, un passo `php-windows` (`scripts/php --windows`) compila il Binding con la nightly di `rust-toolchain-windows` contro PHP 8.3 e 8.5 NTS x64 e lo collega con `rust-lld` (PHP rifiuta un'estensione collegata da un MSVC più nuovo del suo, e il `link.exe` di VS 2022, 14.44, è più nuovo del vs16 di PHP 8.3, 14.29), con clippy, `php -m` che deve elencare `cellstream` e PHPUnit; PHP, devel pack e `composer.phar` li installa `scripts/windows-php.ps1` in `%LOCALAPPDATA%\cellstream\php\<versione>`, e `libclang.dll` per bindgen (con gli header di clang) dall'archivio `clang+llvm-<versione>-x86_64-pc-windows-msvc.tar.xz` delle Release di GitHub di llvm-project in `%LOCALAPPDATA%\cellstream\llvm`, senza installer né UAC, con `LIBCLANG_PATH` sulla sua `bin`; ognuno è fissato col suo SHA256, e se mancano il passo fallisce con l'istruzione per lanciarlo ([#470](https://github.com/zen-sol/cellstream/issues/470), [#757](https://github.com/zen-sol/cellstream/issues/757) 24.7). ZTS su Windows si prova solo in CI (§13).
