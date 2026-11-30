## 7. API PHP

([API PHP di Streaming Read e Streaming Write](https://github.com/zen-sol/cellstream/issues/12), più le decisioni di Style, csv, errori e Document Properties)

La forma di partenza è lo [stub del prototipo](https://github.com/zen-sol/cellstream/blob/prototype/php-api/prototype/php-api/cellstream.stub.php), con i segnaposto `[F]` ormai decisi. Questa sezione è la superficie della v1; il `cellstream.stub.php` vero si scrive da qui. Le docblock dello stub sono in inglese.

```php
namespace CellStream;

// ── Lettura
final class Reader {
    public static function open(string $path, ?Format $format = null, ?int $memoryBudget = null,
        ?string $tempDir = null, bool $rawDates = false, ?CsvOptions $csv = null): self;
    public function format(): Format;
    /** @return \Generator<int, Sheet> chiave = indice da 0 */
    public function sheets(): \Generator;
    /** @return list<string> */
    public function sheetNames(): array;
    public function sheet(string|int $nameOrIndex): Sheet;   // InvalidUsage se non esiste
    public function firstSheet(): Sheet;
    public function properties(): DocumentProperties;
    public function close(): void;
}
final class Sheet {
    public readonly string $name;
    public readonly int $index;
    public readonly SheetVisibility $visibility;
    /** @return \Generator<int, list<mixed>> chiave = numero di riga da 1 */
    public function rows(bool $skipEmptyRows = true): \Generator;
    /** @return \Generator<int, list<?Cell>> null = nessuna Cell presente in quella colonna */
    public function cells(bool $skipEmptyRows = true): \Generator;
    /** @return list<string> per esempio ['A1:C1']; solo dopo aver consumato le righe */
    public function mergedRanges(): array;
    /** @return list<?float> indice 0 = colonna A, null = larghezza di default; in qualsiasi momento */
    public function columnWidths(): array;
}

// ── Scrittura
final class Writer {
    public static function create(string $path, ?Format $format = null, ?int $memoryBudget = null,
        ?string $tempDir = null, StyleFidelity $styleFidelity = StyleFidelity::Approximate,
        ?DocumentProperties $properties = null, ?CsvOptions $csv = null): self;
    /** @param array<int, float> $columnWidths chiave = colonna da 0 */
    public function addSheet(string $name, array $columnWidths = []): SheetWriter;
    public function close(): void;
}
final class SheetWriter {
    /** @param array<int, mixed> $values chiave = colonna da 0; valori semplici o Cell */
    public function addRow(array $values, ?Style $style = null, ?int $at = null): void;
    public function mergeCells(string $range): void;
}

// ── Valori
final class Cell {
    public readonly bool $hasFormula;   // true con $formula null = Formula non traducibile
    public function __construct(
        public readonly mixed $value = null,
        public readonly ?string $formula = null,
        public readonly ?Style $style = null,
    ) {}
}
final class ErrorValue { public function __construct(public readonly string $code) {} }
final class DocumentProperties {
    public function __construct(
        public readonly ?string $title = null, public readonly ?string $subject = null,
        public readonly ?string $author = null, public readonly ?string $keywords = null,
        public readonly ?string $description = null, public readonly ?string $lastModifiedBy = null,
        public readonly ?\DateTimeInterface $created = null, public readonly ?\DateTimeInterface $modified = null,
    ) {}
}

// ── Style (readonly, argomenti con nome, with(...); null = default del File Format)
final class Style {
    public function __construct(
        public readonly ?Font $font = null, public readonly ?string $fill = null,
        public readonly ?Borders $borders = null,
        public readonly ?HAlign $hAlign = null, public readonly ?VAlign $vAlign = null,
        public readonly ?bool $wrapText = null, public readonly ?bool $shrinkToFit = null,
        public readonly ?int $rotation = null, public readonly ?bool $verticalText = null,
        public readonly ?bool $locked = null, public readonly ?bool $hidden = null,
        public readonly ?string $numberFormat = null,
    ) {}
    public function with(mixed ...$changes): self;
}
final class Font {
    public function __construct(
        public readonly ?string $name = null, public readonly ?float $size = null,
        public readonly ?bool $bold = null, public readonly ?bool $italic = null,
        public readonly ?Underline $underline = null, public readonly ?bool $strikethrough = null,
        public readonly ?string $color = null,
    ) {}
}
final class Borders {
    public function __construct(public readonly ?Border $top = null, public readonly ?Border $right = null,
        public readonly ?Border $bottom = null, public readonly ?Border $left = null) {}
    public static function all(BorderStyle $style, ?string $color = null): self;
}
final class Border {
    public function __construct(public readonly BorderStyle $style, public readonly ?string $color = null) {}
}

enum Format: string { case Csv = 'csv'; case Xls = 'xls'; case Xlsx = 'xlsx'; case Ods = 'ods'; }
enum SheetVisibility { case Visible; case Hidden; case VeryHidden; }
enum StyleFidelity { case Approximate; case Strict; }
enum Underline { case Single; case Double; }
enum BorderStyle { case Thin; case Medium; case Dashed; case Dotted; case Thick; case Double; case Hair;
    case MediumDashed; case DashDot; case MediumDashDot; case DashDotDot; case MediumDashDotDot; case SlantDashDot; }
enum HAlign { case General; case Left; case Center; case Right; case Fill; case Justify; case CenterContinuous; case Distributed; }
enum VAlign { case Top; case Center; case Bottom; case Justify; case Distributed; }

// ── csv (§9.4)
final class CsvOptions {
    public function __construct(
        public readonly ?string $delimiter = null, public readonly string $enclosure = '"',
        public readonly ?string $escape = null, public readonly string $encoding = 'UTF-8',
        public readonly string $lineEnding = "\r\n", public readonly bool $sepLine = false,
        public readonly bool $bom = false, public readonly bool $inferTypes = false,
        public readonly string $decimalSeparator = '.', public readonly bool $escapeFormulas = false,
    ) {}
}

// ── Eccezioni (§8.5) e osservabilità
interface Exception extends \Throwable { /* getSheet, getRow, getColumn, getPart, getOffset */ }
function memory_usage(): int {}
function memory_peak_usage(): int {}
```

### 7.1 Mappatura dei Value

| Value | Lettura → PHP | Scrittura PHP → |
|---|---|---|
| Empty | `null` | `null` |
| String | `string` | `string`, mai inferita: `"123"` e `"=A1"` restano String |
| Number | `int` se intero ed entro ±2^53, altrimenti `float` | `int` o `float`; `InvalidValue` per `int` oltre ±2^53, `NAN`, `INF` |
| Bool | `bool` | `bool` |
| Error | `ErrorValue` | `ErrorValue` |
| Date, DateTime | `DateTimeImmutable` nel fuso `date_default_timezone_get()`, ora da parete invariata (Date alle 00:00:00) | qualsiasi `DateTimeInterface`: si scrive l'ora da parete, ignorando il fuso. Un `DateTimeInterface` produce sempre DateTime, mai Date |
| Duration | `DateInterval` | `DateInterval` |

Document Properties: le date sono `DateTimeImmutable` in UTC.

### 7.2 Comportamento

- **Opzioni** come argomenti con nome; i default vengono dagli INI `cellstream.memory_budget` (notazione di `memory_limit`, default `64M`) e `cellstream.temp_dir` (default `sys_get_temp_dir()`). Opzioni non valide o in conflitto: `\ValueError`.
- **Riconoscimento del formato in lettura** dal contenuto, mai dall'estensione: CFB → xls, ZIP con `[Content_Types].xml` → xlsx/xlsm, ZIP con `mimetype` → ods, con i nomi confrontati come in §9.1. Altro → `UnsupportedFormat`, anche un ZIP vuoto o senza nessuna delle due parti; un ZIP la cui central directory non si legge dà gli errori della lettura degli xlsx (`Corrupt`, o `Io` dalla sorgente) ([#296](https://github.com/zen-sol/cellstream/issues/296)). Un CFB con lo stream `EncryptionInfo` nello storage radice è un xlsx cifrato ([MS-OFFCRYPTO] 2.3.4) e dà `Encrypted`, prima del confronto con il formato dichiarato; un CFB che non si riesce a leggere dà `Corrupt`. Il csv va sempre dichiarato con `format: Format::Csv`. Un `$path` non seekable (per esempio `php://stdin`) passa da `spool` in `tempDir`.
- **`$path`**: un percorso del filesystem passa dall'output su percorso del Core (file fratello e rinomina, §10.4) e da `open_path`; ogni altro URL (`php://output`, `php://stdin`, `data://`, `php://filter/…`) passa dallo strato degli stream di PHP, e `close()` chiude lo stream PHP, così un filtro di scrittura emette la sua coda. Base64 senza API dedicata: `Reader::open('data://application/octet-stream;base64,' . $b64)` in lettura; in scrittura `php://filter/write=convert.base64-encode/resource=…`, oppure `ob_start()`, `php://output` e `base64_encode(ob_get_clean())`. `php://memory` e `php://temp` come `$path` non servono: lo stream lo apre il Binding e l'utente non lo raggiunge ([#460](https://github.com/zen-sol/cellstream/issues/460)).
- **Formato in scrittura** dall'estensione di `$path` (`.csv`, `.xls`, `.xlsx`, `.ods`); con `php://output` o un'estensione diversa va dichiarato, altrimenti `\ValueError`.
- **Righe**: la chiave è il numero di riga del file, da 1. La riga è una lista densa indicizzata da 0 (colonna A), senza gli Empty finali. Con `skipEmptyRows: false` arriva `[]` per le righe mancanti fra due righe presenti.
- **`rows()` e `cells()`** vedono righe diverse quando ci sono Cell vuote con Style (§9.0): per `rows()` una riga di sole Cell vuote è vuota, per `cells()` no.
- **Uno Sheet alla volta**: aprirne un altro invalida l'iterazione in corso (`InvalidUsage` se la si riprende). Un `Sheet` si itera una volta sola.
- **Scrittura**: un solo Sheet aperto, `addSheet()` chiude il precedente; i metodi di un `SheetWriter` chiuso danno `InvalidUsage`. `at:` è il numero di riga da 1, strettamente crescente, altrimenti `InvalidUsage`. Lo Style di riga vale per le Cell che non ne hanno uno proprio. `Cell(null, style: ...)` scrive una Cell vuota con Style.
- **`close()` è obbligatorio.** Un Writer distrutto senza `close()` scarta il file parziale ed emette `E_WARNING`. Con un csv su `php://output` i byte già inviati restano.
- **Style**: il Binding mappa ogni oggetto `Style` su uno `StyleId` con una cache; con `StyleFidelity::Strict` l'errore arriva la prima volta che il Binding vede l'oggetto.
- **Osservabilità**: `memory_usage()` e `memory_peak_usage()` riportano la memoria nativa di cellstream in tutto il processo (contatore globale, §10.1).

### 7.3 Requisiti del Binding

([Panic ed eccezioni PHP con ext-php-rs 0.16](https://github.com/zen-sol/cellstream/issues/23))

- ext-php-rs 0.16.x a versione bloccata; **solo handler generati dalle macro**, nessun `extern "C"` scritto a mano.
- `panic = "unwind"` obbligatorio, con `compile_error!` sotto `cfg(not(panic = "unwind"))`. Un panic diventa `\Error` ("Rust panic: …") e avvelena l'oggetto.
- Lo stato di Reader e Writer sta negli oggetti `#[php_class]`, non sullo stack degli handler: il bailout di PHP salta i `Drop` su Linux e macOS, mentre `free_obj` li esegue sempre allo shutdown.
- Il Binding non emette mai `E_ERROR`. Gli unici `E_WARNING` sono il Writer distrutto senza `close()` e il panic in `Drop` (di ext-php-rs).
- `#[global_allocator]` che avvolge `System` con contatori atomici, per `memory_usage()`.
- Su Windows serve una Rust nightly fissata (vectorcall); il Core resta su stable. Gli stub si generano su Linux.
