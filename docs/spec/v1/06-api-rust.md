## 6. API Rust

([Forma dell'API Rust del Core](https://github.com/zen-sol/cellstream/issues/11), [ADR 0002](../../adr/0002-sheet-cursor-instead-of-borrowed-sheet.md))

Schizzo delle firme pubbliche. Nomi e forma sono decisi; i dettagli dei tipi (lifetime, `impl Trait`, nomi dei metodi builder) li fissa l'implementazione, senza cambiare il comportamento.

```rust
// ── Comuni
#[non_exhaustive] pub enum Format { Csv, Xls, Xlsx, Ods }
impl Format { pub fn from_path(path: impl AsRef<Path>) -> Option<Format>; }  // dall'estensione, come create_path
pub type Result<T> = std::result::Result<T, cellstream::Error>;
#[derive(Clone, Copy)] pub struct StyleId(/* opaco */);
pub struct CellRange { /* prima e ultima riga u32, prima e ultima colonna u16, base 0 */ }  // Display e FromStr in notazione A1 (§7.2)

// ── Streaming Read
#[non_exhaustive] #[derive(Default)]
pub struct ReadOptions { /* memory_budget, temp_dir, raw_dates, format, csv, password */ }

#[non_exhaustive]
pub enum Reader<R> { Csv(csv::Reader<R>), Xlsx(xlsx::Reader<R>), Xls(xls::Reader<R>), Ods(ods::Reader<R>) }

impl<R: Read + Seek> Reader<R> {
    /// Riconosce il formato dal contenuto; il csv va dichiarato in `options`.
    pub fn open(source: R, options: ReadOptions) -> Result<Self>;
    /// I metodi della facciata chiedono `Seek`; un csv senza `Seek` si legge
    /// con `csv::Reader::open`, che chiede solo `Read`.
    pub fn open_csv(source: R, options: ReadOptions) -> Result<Self>;
}
pub fn open_path(path: impl AsRef<Path>, options: ReadOptions) -> Result<Reader<File>>;
/// Copia un input senza seek in un file temporaneo anonimo. Il Core non lo fa mai di nascosto.
pub fn spool(source: impl Read, temp_dir: &Path) -> Result<File>;

impl<R> Reader<R> {
    pub fn format(&self) -> Format;
    pub fn sheets(&mut self) -> Result<&[SheetInfo]>;       // nome, visibilità e SheetKind, in ordine
    pub fn active_sheet(&mut self) -> Result<usize>;        // l'indice dello Sheet attivo
    pub fn select_sheet(&mut self, sheet: SheetSelector) -> Result<usize>; // per indice o nome; dà l'indice
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>>;
    pub fn column_widths(&mut self) -> Result<ColumnWidths>;  // dopo select_sheet
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]>;  // dopo l'ultima riga
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)>;     // righe e colonne, dopo l'ultima riga
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>>; // None se il file non lo dice, dopo l'ultima riga
    pub fn style(&self, id: StyleId) -> Result<&Style>;
    pub fn properties(&mut self) -> Result<DocumentProperties>;
    pub fn unread_contents(&mut self) -> Result<Vec<(UnreadContent, u64)>>;  // in qualsiasi momento
}
#[non_exhaustive] pub enum UnreadContent { Image, Chart, Comment, Macro, PivotTable, DataValidation, ConditionalFormat, Table, DefinedName }

pub struct RowRef<'a> { /* buffer riusati */ }
impl<'a> RowRef<'a> {
    pub fn index(&self) -> u32;                                         // base 0
    pub fn cells(&self) -> impl Iterator<Item = (u16, CellRef<'_>)>;    // sparsa, colonne crescenti
    pub fn get(&self, column: u16) -> Option<CellRef<'_>>;
}
impl CellRef<'_> {
    pub fn value(&self) -> Value<'_>;
    pub fn rich_text(&self) -> Option<RichText>;    // i tratti di una String, se ha un Font suo in qualche tratto (§5.1)
    pub fn style(&self) -> StyleId;
    pub fn has_formula(&self) -> bool;
    pub fn formula(&self) -> Option<Cow<'_, str>>;  // tradotta solo qui
    pub fn array_kind(&self) -> Option<ArrayKind>;    // Formula matrice (§5.2)
    pub fn array_range(&self) -> Option<CellRange>;
}
#[non_exhaustive] pub enum ArrayKind { Dynamic, Classic }

// ── Streaming Write
#[non_exhaustive] #[derive(Default)]
pub struct WriteOptions { /* memory_budget, temp_dir, style_fidelity, properties, compression, normal_font, format, csv, password */ }

#[non_exhaustive]
pub enum Writer<W: Write> { Csv(..), Xlsx(..), Xls(..), Ods(..) }

impl<W: Write> Writer<W> {
    pub fn create(sink: W, format: Format, options: WriteOptions) -> Result<Self>;
    pub fn add_style(&mut self, style: Style) -> Result<StyleId>;
    /// `&[]` e `&[(0, 10.0)]`, le sole larghezze, si convertono in `SheetOptions`.
    pub fn start_sheet<'a>(&mut self, name: &str, options: impl Into<SheetOptions<'a>>) -> Result<()>;
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()>;
    pub fn add_row<'a>(&mut self, row: u32,
                       cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
                       row_style: Option<StyleId>) -> Result<()>;
    pub fn finish(self) -> Result<W>;
}
#[non_exhaustive] #[derive(Default)]
pub struct SheetOptions<'a> { /* column_widths, default_column_width, visibility, active, con metodi builder */ }
/// Formato dall'estensione; scrive su un file fratello e lo rinomina in `finish()` (§10.4).
pub fn create_path(path: impl AsRef<Path>, options: WriteOptions) -> Result<Writer<File>>;

// ── Conversion
/// Copia il Workbook di `from` in `to`, nel formato dell'estensione di `to`; dà ciò che si è perso.
pub fn convert_path(from: impl AsRef<Path>, to: impl AsRef<Path>, options: ConvertOptions<'_>) -> Result<ConversionReport>;
#[non_exhaustive] #[derive(Default)]
pub struct ConvertOptions<'a> { /* read, write, strict, values_only, csv_sheet, remove_password, con metodi builder */ }
impl ConversionReport { pub fn is_empty(&self) -> bool; pub fn losses(&self) -> &[Losses];
                        pub fn unread_contents(&self) -> &[(UnreadContent, u64)];
                        pub fn unread_contents_incomplete(&self) -> bool; }
impl Losses {  // una per motivo
    pub fn reason(&self) -> LossReason;
    pub fn count(&self) -> u64;
    pub fn first(&self) -> &[Error];  // le prime 10: gli errori che darebbe `strict`
}
// ── Export
pub mod export {
    /// Esporta in JSON lo Sheet `sheet`, o tutti con `None`; `header_row` (base 0) è la riga coi nomi dei campi, `None` se non c'è.
    pub fn json(from: impl AsRef<Path>, to: impl AsRef<Path>, sheet: Option<SheetSelector<'_>>,
                header_row: Option<u32>, options: ExportOptions) -> Result<ConversionReport>;
    /// Lo Sheet `sheet` in JSON Lines, un oggetto per riga, o in TSV; senza Formule.
    pub fn json_lines(from: impl AsRef<Path>, to: impl AsRef<Path>, sheet: SheetSelector<'_>,
                      header_row: Option<u32>, options: ExportOptions) -> Result<ConversionReport>;
    pub fn tsv(from: impl AsRef<Path>, to: impl AsRef<Path>, sheet: SheetSelector<'_>,
               header_row: Option<u32>, options: ExportOptions) -> Result<ConversionReport>;
    /// Lo Sheet `sheet` in XML, un elemento per riga, con le Formule.
    pub fn xml(from: impl AsRef<Path>, to: impl AsRef<Path>, sheet: SheetSelector<'_>,
               header_row: Option<u32>, options: ExportOptions) -> Result<ConversionReport>;
    /// Lo Sheet `sheet` in SQL, un `INSERT` per riga nella tabella `table` di `database`; senza Formule.
    pub fn sql(from: impl AsRef<Path>, to: impl AsRef<Path>, sheet: SheetSelector<'_>, header_row: Option<u32>,
               database: Database, table: &str, options: ExportOptions) -> Result<ConversionReport>;
    #[non_exhaustive] pub enum Database { MySql, PostgreSql, Sqlite }
    #[non_exhaustive] #[derive(Default)]
    pub struct ExportOptions { /* read, strict, values_only, remove_password, escape_formulas (solo TSV), con metodi builder */ }
}
#[non_exhaustive] pub enum LossReason { Formula, ErrorValue, Style, MergedRange, DocumentProperties, Sheet, Visibility, Character }

#[non_exhaustive]
pub struct CellInput<'a> { pub value: Value<'a>, pub formula: Option<&'a str>, pub style: Option<StyleId>,
                           pub array_kind: Option<ArrayKind>, pub array_range: Option<CellRange> }  // e i builder with_*

// ── Editing (§9.6, Fase 12)
#[non_exhaustive] #[derive(Default)]
pub struct EditOptions { /* memory_budget, temp_dir, format, csv, password, con metodi builder */ }
#[non_exhaustive] #[derive(Default)]
pub struct SaveOptions { /* password, remove_password, con metodi builder */ }
impl<R: Read + Seek> Editor<R> {   // enum per File Format, come Reader
    pub fn open(source: R, options: EditOptions) -> Result<Self>;
    pub fn format(&self) -> Format;
    pub fn sheets(&self) -> &[SheetInfo];
    pub fn select_sheet(&mut self, sheet: SheetSelector) -> Result<usize>;
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId>;                         // per CellInput::style
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()>;  // Empty svuota, lo Style resta
    pub fn set_style(&mut self, range: CellRange, style: &Style) -> Result<()>;            // solo le proprietà date
    pub fn clear_style(&mut self, range: CellRange) -> Result<()>;
    pub fn append_row<'a>(&mut self, cells: impl IntoIterator<Item = (u16, CellInput<'a>)>) -> Result<()>;
    // blocco B
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize>;   // in fondo, e corrente
    pub fn rename_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>, new_name: &str) -> Result<()>;
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()>;
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()>;      // None = default dello Sheet
    pub fn set_default_column_width(&mut self, width: Option<f64>) -> Result<()>;
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()>;
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()>;
    // blocco C
    pub fn insert_rows(&mut self, row: u32, count: u32) -> Result<()>;                     // prima di `row`
    pub fn delete_rows(&mut self, row: u32, count: u32) -> Result<()>;
    pub fn insert_columns(&mut self, column: u16, count: u16) -> Result<()>;               // prima di `column`
    pub fn delete_columns(&mut self, column: u16, count: u16) -> Result<()>;
    pub fn set_properties(&mut self, properties: DocumentProperties) -> Result<()>;        // solo quelle date
    pub fn clear_properties(&mut self) -> Result<()>;
    pub fn save<W: Write>(self, sink: W, options: SaveOptions) -> Result<W>;
    pub fn save_path(self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()>;    // anche quello del file aperto
}
pub fn edit_path(path: impl AsRef<Path>, options: EditOptions) -> Result<Editor<File>>;

// Rich Text (§5.1)
pub struct RichText { /* il testo e i tratti */ }
impl RichText {
    pub fn new(runs: impl IntoIterator<Item = TextRun>) -> Self;
    pub fn text(&self) -> &str;
    pub fn runs(&self) -> &[TextRun];
}
#[non_exhaustive] pub struct TextRun { pub text: String, pub font: Option<Font> }  // new(text), with_font(font)
writer.add_row(0, [(0, CellInput::new(&RichText::new([TextRun::new("Totale "), TextRun::new("importante").with_font(bold)])))], None)?;

// =SORT(A1:A3) in E1, che Excel espande su E1:E3; senza il tipo mostrerebbe =@SORT(A1:A3), con un solo valore
writer.add_row(0, [(4, CellInput::new(1.0).with_formula("=SORT(A1:A3)").with_array_kind(ArrayKind::Dynamic))], None)?;
```

Regole di comportamento:

- **Indici** a base 0: righe `u32`, colonne `u16`, senza newtype. Il Binding converte a base 1 dove serve.
- **`next_row()`** restituisce una riga presa in prestito, valida fino alla chiamata successiva. Non implementa `Iterator`. Un adattatore più lento produce righe possedute.
- **Righe sparse**: una riga contiene le Cell presenti (§9.0). Le righe senza Cell presenti non si restituiscono.
- **Uno Sheet alla volta**: `select_sheet()` chiude lo Sheet precedente e dà l'indice dello Sheet scelto, anche per un nome abbinato senza maiuscole, così il Binding non ripete la regola dei nomi ([Fase 7, 7.11](https://github.com/zen-sol/cellstream/issues/471), decisione dell'utente). Gli Sheet si selezionano in qualsiasi ordine, anche all'indietro (su ods costa una passata su `content.xml`).
- **`SheetKind`** ([Grilling della Fase 9](https://github.com/zen-sol/cellstream/issues/736), Q14, [#172](https://github.com/zen-sol/cellstream/issues/172)): `SheetInfo::kind` è un `#[non_exhaustive] pub enum SheetKind { Worksheet, Chartsheet, DialogSheet, MacroSheet, VbModule }`; `sheets()` elenca ogni foglio del file col suo tipo (uno di un tipo sconosciuto si salta, §9.0), e gli indici seguono l'ordine delle schede; ods e csv danno sempre `Worksheet`. `select_sheet()` accetta ogni foglio: uno che non è `Worksheet` dà zero righe, nessuna larghezza e nessuna cella unita (leggerne le Cell, come quelle di un macro sheet, è [#737](https://github.com/zen-sol/cellstream/issues/737)).
- **Sheet attivo in lettura** (decisione dell'utente, [Fase 11, 11.12a](https://github.com/zen-sol/cellstream/issues/827), [#831](https://github.com/zen-sol/cellstream/issues/831), 2026-12-26): `active_sheet()` dà l'indice, fra quelli di `sheets()`, dello Sheet aperto quando il Workbook è stato salvato, e non lo seleziona; si può chiamare in qualsiasi momento. È il primo Sheet quando il file non lo dice, come ogni ods salvato da Excel, o quando nomina uno Sheet che non c'è; in un csv è l'unico. Può essere nascosto, anche in un ods, dove LibreOffice apre invece il primo visibile dopo di lui, e di qualsiasi `SheetKind`: Excel apre anche quelli (provato il 2026-12-26). Se la parte del file che lo dice è rotta vale il primo Sheet, senza errore (decisioni dell'utente, 11.12a, 2026-12-26). Le regole dei formati sono in §9.1, §9.2 e §9.3.
- **Riquadri bloccati in lettura** (decisione dell'utente, [Fase 11, 11.12b](https://github.com/zen-sol/cellstream/issues/827), [#832](https://github.com/zen-sol/cellstream/issues/832), 2026-12-26): `frozen_panes()` dà quante righe e quante colonne restano ferme, `(0, 0)` quando non ce ne sono, dopo l'ultima riga come `merged_ranges()` (prima: `Usage`), perché in xls il dato sta dopo le celle; chi non lo chiede non paga niente. Le righe si contano come sono ferme sullo schermo: uno Sheet bloccato mentre era scorso (`topLeftCell="A5"`, `ySplit="2"`) dà 2 righe, e riscritto blocca le righe 1 e 2. I riquadri divisi ma non bloccati si ignorano; un blocco illeggibile vale nessun blocco, senza errore: un asse alla volta, così un numero di colonne illeggibile o oltre la griglia lascia valere le righe, come in Excel e in LibreOffice (risposta dell'utente, 11.12b, 2026-12-26). Di un Workbook con più finestre vale la prima, anche se non ha un blocco e un'altra sì (risposta dell'utente, 11.12b, 2026-12-26). Un csv non ne ha.
- **Orientamento di stampa in lettura** (decisione dell'utente, [Fase 11, 11.12d](https://github.com/zen-sol/cellstream/issues/827), [#832](https://github.com/zen-sol/cellstream/issues/832), 2026-12-26): `page_orientation()` dà `Some(PageOrientation::Portrait)` o `Some(PageOrientation::Landscape)`, e `None` ogni volta che il file non lo dice (§9.0), dopo l'ultima riga come `merged_ranges()` (prima: `Usage`); chi non lo chiede non paga niente. `PageOrientation` è un `#[non_exhaustive] pub enum` con questi due casi; "Page" perché in Excel l'orientamento è anche quello del testo di una Cell (risposta dell'utente, 11.12d, 2026-12-26). Le altre impostazioni di stampa non si leggono.
- **`next_row()`** prima di qualsiasi `select_sheet()` dà `Usage` (recuperabile); dopo l'ultima riga dà `None` a ogni chiamata. **`rows()`** è l'adattatore con le righe possedute (`Rows`, un `Iterator<Item = Result<Row>>`): toglie le Cell Empty in fondo alla riga e salta le righe senza Value (§9.0); dopo un errore l'iteratore finisce ([Fase 4, 4.15](https://github.com/zen-sol/cellstream/issues/178)).
- **Selezione per nome**: vince il primo nome esatto (un file può avere due Sheet con lo stesso nome: si leggono entrambi, per nome vale il primo; un nome vuoto dà `Corrupt` in `open`, in xlsx come in xls; decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)); se non c'è, il primo nome uguale senza distinzione fra maiuscole e minuscole, con lo stesso confronto dell'unicità in scrittura (la regola è in §5.2); nessuna corrispondenza dà `Usage`. Per indice contano solo gli Sheet di `sheets()` (§9.0) ([Grilling della Fase 4](https://github.com/zen-sol/cellstream/issues/171), Q18).
- **Writer**: un solo Sheet aperto; `start_sheet()` chiude il precedente. Righe strettamente crescenti e colonne strettamente crescenti nella riga, altrimenti `Usage`. `CellInput` è preso in prestito: il Core copia subito ciò che gli serve.
- **Formato in scrittura**: `create_path` lo prende da `WriteOptions::format` se c'è, altrimenti dall'estensione (`.csv`, `.xls`, `.xlsx`, `.ods`, senza distinguere maiuscole e minuscole); un'estensione che non nomina un File Format, senza `format`, dà `Usage`. In `Writer::create` un `WriteOptions::format` diverso dal formato dato dà `Usage`. Finché il writer di un File Format non esiste, `create` e `create_path` danno `UnsupportedFormat`.
- **Formato in lettura**: si riconosce sempre dal contenuto (§7.2); un `ReadOptions::format` diverso dal contenuto dà `Usage` in `open` e `open_path`, e `open_csv` con un formato dichiarato diverso dal csv dà `Usage`. Un csv dichiarato non si confronta col contenuto: `open` con `format: Csv` legge come csv anche un xlsx ([8.17a](https://github.com/zen-sol/cellstream/issues/523), decisione dell'utente). Finché il lettore di un File Format non esiste, aprirlo dà `UnsupportedFormat`, come per i writer; le varianti di `Reader` e i suoi metodi arrivano con i lettori. Come `xlsx::Writer::create`, `xlsx::Reader::open(source, options)` apre un xlsx senza riconoscere il formato (un `ReadOptions::format` diverso da xlsx dà `Usage`) e ha gli stessi metodi della facciata ([Fase 4, 4.13](https://github.com/zen-sol/cellstream/issues/178)); così `xls::Reader::open`, che dà `Usage` per un formato dichiarato diverso da xls ([#343](https://github.com/zen-sol/cellstream/issues/343)), e `ods::Reader::open` (Q1 della [Fase 6](https://github.com/zen-sol/cellstream/issues/348)). Così `csv::Reader::open(source, options)`, che ha anche `rows()` e chiede solo `Read`: è la strada per un csv senza `Seek`, perché i metodi della facciata chiedono `Seek` come i lettori di xlsx e xls, e così anche `open_csv` ([Fase 5, 5.6](https://github.com/zen-sol/cellstream/issues/321)). `select_sheet` accetta `impl Into<SheetSelector>` (un `usize` o un `&str`); `ColumnWidths` dà `get(column)` in caratteri e `get_pixels(column)` in pixel a 96 DPI (None = nessuna larghezza esplicita), `iter()` e `iter_pixels()` sulle colonne con larghezza esplicita, e tiene gli intervalli del file senza espanderli ([Fase 4, 4.17](https://github.com/zen-sol/cellstream/issues/178)); `default_width()` e `default_width_pixels()` danno la larghezza di default dello Sheet, None per quella standard (§5.4; **Decisione dell'utente** ([Fase 11, 11.3d](https://github.com/zen-sol/cellstream/issues/827), [#175](https://github.com/zen-sol/cellstream/issues/175))). Oltre lo schizzo, l'API pubblica ha i tipi posseduti `Row` e `Cell` che dà `rows()`, `RowRef::to_row()` che copia una riga presa in prestito, `SheetInfo` (nome e visibilità) e `SheetVisibility` (`#[non_exhaustive]`) ([#296](https://github.com/zen-sol/cellstream/issues/296)).
- **`DocumentProperties`** (§5.6): `#[non_exhaustive]`, `Default`, `PartialEq` senza `Eq`, coi campi delle dodici proprietà standard e `custom: Vec<(String, PropertyValue)>`; `#[non_exhaustive] pub enum PropertyValue { String(String), Number(f64), Bool(bool), Timestamp(Timestamp) }` (decisione dell'utente, [Fase 11, 11.4a](https://github.com/zen-sol/cellstream/issues/827)).
- **Almeno uno Sheet**: `finish()` senza nessuno `start_sheet()` dà `Usage`, in ogni File Format tranne il csv, e così senza nessuno Sheet visibile (§9.0); il Core non crea Sheet da sé.
- **`finish()` è obbligatorio.** Un `Drop` senza `finish()` scarta il lavoro in silenzio (file temporanei e file fratello cancellati); l'avviso lo emette il Binding.
- **Un Writer si usa nel processo che l'ha creato** (decisione dell'utente, [Fase 11, 11.5f](https://github.com/zen-sol/cellstream/issues/827), [#563](https://github.com/zen-sol/cellstream/issues/563)), in ogni File Format: un `fork` copia il Writer ma non il thread che comprime (§4.6), e i file restano quelli del padre. Il Writer ricorda il processo che l'ha creato e lo controlla (`process.rs`) a ogni blocco da 64 KiB passato al thread, a ogni scrittura dei suoi buffer sull'output o su un file temporaneo e a `finish()`, mai a ogni riga, perché `getpid` costa circa 250 ns. In un altro processo dà sempre `Io`, a una delle scritture o al più tardi a `finish()`, anche con pochi byte, con un messaggio che dice la causa e il rimedio (crearne un altro nel processo figlio), senza bloccarsi e senza lasciare un file parziale. Il figlio non scrive nei file del padre e non cancella il suo file fratello (§10.4), nemmeno quando finisce: il padre continua a scrivere e a chiudere.
- **`StyleId` di un altro oggetto**: **Decisione dell'utente** ([Fase 11, 11.4e](https://github.com/zen-sol/cellstream/issues/827), [#55](https://github.com/zen-sol/cellstream/issues/55)): uno `StyleId` porta l'identità del Reader o del Writer che l'ha dato, e usarlo altrove dà `Usage`: nei Writer di xlsx, xls e ods (`add_row`) e in `Reader::style`, che per questo restituisce un `Result`, in ogni File Format, csv compreso. Il Writer csv accetta qualsiasi `StyleId`, perché scarta gli Style (§9.4). L'identità è dell'oggetto, non del file: gli `StyleId` di due Reader dello stesso file sono diversi, e così due righe uguali lette da due Reader; restano validi passando a un altro Sheet dello stesso Reader. Tempi: xlsx e ods uguali, xls +1,7% in lettura e +1,6% in scrittura, accettati; la memoria non cresce (decisione dell'utente, 2026-12-25).
- **Opzioni**: `ReadOptions` e `WriteOptions` sono `#[non_exhaustive]`, con `Default` e metodi builder. Opzioni in conflitto danno `Usage`.
- **Livello di compressione** (decisioni dell'utente, [Fase 11, 11.5g](https://github.com/zen-sol/cellstream/issues/827), [#833](https://github.com/zen-sol/cellstream/issues/833)): `WriteOptions::compression(u8)` è il livello deflate di xlsx e ods, un numero da 1 (più veloce) a 9 (file più piccolo) come in zlib; il default è 5, che rispetto al 6 di zlib scrive xlsx in circa l'11% di tempo in meno e ods nel 6%, con file più grandi dello 0% e del 2% (con molti Style, fino al 6% in ods). Un altro numero dà `Usage` in `create` e `create_path`, come le altre opzioni non valide; csv e xls, che non comprimono, lo ignorano senza controllarlo, come `CsvOptions` negli altri formati (§9.4).
- **Font Normal** (decisione dell'utente, [Fase 11, 11.3c](https://github.com/zen-sol/cellstream/issues/827), [#39](https://github.com/zen-sol/cellstream/issues/39)): `WriteOptions::normal_font(nome, punti)`, con le regole di §5.4; un font che il formato non accetta in uno Style dà lo stesso errore in `create` e `create_path` (`InvalidValue`, `LimitExceeded`).
- **Password** (decisione dell'utente, [Fase 11, 11.8](https://github.com/zen-sol/cellstream/issues/827), [#32](https://github.com/zen-sol/cellstream/issues/32)): `password` di `ReadOptions` e di `WriteOptions`. Non compare mai in un messaggio, nel `Debug` delle opzioni o in un log. In scrittura un csv con una password è un'opzione in conflitto, `Usage` prima di toccare la destinazione: mai un file in chiaro. Ogni Writer passa da `WriteOptions::check_password`, che rifiuta anche una password vuota (`Usage`) o troppo lunga (`LimitExceeded`), e un xls, col motivo. Le regole sono in §9.5.
- **`SheetOptions`** (**Decisione dell'utente** ([Fase 11, 11.3d](https://github.com/zen-sol/cellstream/issues/827), [#175](https://github.com/zen-sol/cellstream/issues/175))): il secondo argomento di `start_sheet`, con le larghezze delle colonne (`column_widths`) quella di default (`default_column_width`) e, dalla 11.7a, la visibilità (`visibility`, default `Visible`, §9.0) e, dalla 11.12a, lo Sheet attivo (`active`, default `false`, §9.0) e, dalla 11.12b, le righe e le colonne bloccate (`frozen_panes(righe, colonne)`, default nessuna, §9.1-§9.3; il csv le ignora) e, dalla 11.12d, l'orientamento di stampa (`page_orientation`, default non detto, §9.0); ci si aggiungeranno le altre opzioni dello Sheet senza rompere chi chiama. Le sole larghezze (`&[(u16, f64)]`, un array o un `Vec` per riferimento) si convertono in `SheetOptions`.
- **Contenuti non letti** (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), [#835](https://github.com/zen-sol/cellstream/issues/835), 2026-12-25)): `Reader::unread_contents()` dice che cosa il Workbook contiene e cellstream non legge, a coppie tipo e numero, solo i tipi presenti e nell'ordine di `UnreadContent`; un csv non ne ha. Conta tutto il file ogni volta che lo si chiede, scorrendolo: chi non lo chiede non paga niente. Si può chiamare in qualsiasi momento, senza perdere il punto della lettura. Si conta ciò che l'utente vede: ogni immagine e ogni grafico tante volte quante appare, anche in un gruppo o, per le immagini, in una Cell o come sfondo dello Sheet; un grafico che è un foglio; ogni Cell con un commento, una volta anche se ha risposte; ogni regola di convalida e di formattazione condizionale; le macro 1 per file, in VBA o in fogli macro. Restano fuori, e la documentazione lo dice, forme, pulsanti e altri controlli, documenti incorporati, filtri e impostazioni di stampa, quindi anche le immagini di un'intestazione, i nomi definiti di filtri e stampa e quelli nascosti. Una parte da contare che è rotta o manca, per esempio un disegno citato da uno Sheet, dà `Corrupt`, che non avvelena: il Reader continua a leggere, come dopo `properties()` (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), 2026-12-25)). Un ods senza `META-INF/manifest.xml`, che dice quali oggetti sono grafici, è fra questi: le righe si leggono, `unread_contents()` dà `Corrupt` (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), 2026-12-26)). Come si trovano in ogni formato: §9.1, §9.2, §9.3.

**Editing** (decisioni dell'utente, [Fase 12](https://github.com/zen-sol/cellstream/issues/889), grilling del 2026-12-28): `Editor` è un tipo nuovo, quindi Reader e Writer non cambiano. Gli indici sono a base 0, come nel resto del Core. Il comportamento è in §9.6.

- **Opzioni e nomi** (decisione dell'utente, [Fase 12, 12.1c](https://github.com/zen-sol/cellstream/issues/889), 2026-12-28): quelli del blocco qui sopra. Non c'è `style_fidelity`: vale sempre `Approximate`. Non c'è `compression`: le parti riscritte usano il livello 5, quelle copiate restano com'erano. Il csv si dichiara con `EditOptions::format(Format::Csv)`, senza un `open_csv`. Come per Reader e Writer, `xlsx::Editor` ha gli stessi metodi della facciata e apre senza riconoscere il formato.
- **Sheet corrente** (stessa decisione): `select_sheet` di un foglio che non è `Worksheet` è `Usage`; un Workbook senza fogli di lavoro si apre, e la prima modifica è `Usage`.
- **Style di una `CellInput`** (stessa decisione): è uno `StyleId` di `Editor::add_style`, e cambia solo le proprietà date, come `set_style`; vale anche in `append_row`.
- **Sheet, larghezze, unioni e Document Properties** (decisione dell'utente, [Fase 12, 12.8](https://github.com/zen-sol/cellstream/issues/889), E2, 2026-12-29): i nomi del blocco qui sopra. `add_sheet` dà l'indice del nuovo Sheet, che diventa quello corrente; larghezze e unioni vanno allo Sheet corrente, come le modifiche alle Cell.

**Export** (decisioni dell'utente, [Fase 11, 11.10](https://github.com/zen-sol/cellstream/issues/827), pre-volo, 2026-12-26, [#645](https://github.com/zen-sol/cellstream/issues/645)):

- **Una funzione per formato**, in `export`, coi parametri che a quel formato servono. Un'Export dà i Value e, in JSON e XML, le Formule: Style, larghezze e celle unite si ignorano, e non sono perdite.
- **`header_row`** non ha un default: è la riga coi nomi dei campi, o `None`. Si esportano le righe sotto; quelle sopra no. Oltre la fine dello Sheet dà zero righe.
- **Nomi dei campi**: il testo dell'intestazione. Vuoto, o senza intestazione, la lettera della colonna; doppio, `Totale_2`. Un'intestazione che non è una String ha il testo che avrebbe in csv (`2026`, `2026-12-25`, `TRUE`), e un Error Value il suo codice (`#N/A`), che così non è una perdita. Un nome doppio prende il primo numero che non dà il nome di un'altra colonna, quindi un titolo del file non cambia mai: `x`, `x`, `x_2` danno `x`, `x_3`, `x_2`; fra due nomi uguali, anche se uno è una lettera, resta com'è quello più a sinistra: `B` e una colonna B senza titolo danno `B`, `B_2` (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)).
- **Righe**: ogni riga ha gli stessi campi, `null` per una Cell vuota; una riga vuota si salta. Per la larghezza e per dire se una riga è vuota conta solo una Cell con un Value o con una Formula, anche senza risultato salvato; una che ha solo uno Style no (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)). La larghezza viene da una prima lettura dello Sheet, a memoria costante; un csv, che si legge una volta sola, si riapre.
- **Value**: date in ISO 8601 (`2026-12-25T10:30:00`); Duration (`36:30:00`) e Number come in csv (§9.4); un Error Value è `null`, ed è una perdita.
- **Resoconto, `strict`, password, file di arrivo**: come in `convert_path`, sotto. Una sorgente con password vuole `remove_password`, perché un'Export non ne ha (§9.5).
- **Sheet**: dove `sheet` è facoltativo, senza si esportano tutti i fogli di lavoro, anche quelli nascosti, con la stessa `header_row`; gli altri, come i grafici, si saltano e sono perdite, come in `convert_path`; un Workbook senza fogli di lavoro è un errore `Usage`, come lì (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)). I nomi dei campi contano nel Memory Budget uno Sheet alla volta.
- **Formule** (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)): dove il formato ha un posto per loro si scrivono accanto al Value, col testo di §5.2; una che non si legge è una perdita, e il suo Value resta. Di una Formula matrice si scrive il testo come delle altre, e il tipo e l'intervallo che mancano non sono una perdita. Una Formula nella riga d'intestazione dà il nome del campo col suo Value, e non è una perdita. Con `values_only` non si scrivono, e non sono perdite.
- **JSON** (`export::json`): la forma di #645, con una riga del file per ogni riga dello Sheet; `row` è il numero che mostra Excel, da 1, e `formulas` c'è solo nelle righe che hanno una Formula.
- **Formati senza posto per le Formule** (JSON Lines, TSV, Markdown, SQL): solo i Value; ogni Formula sotto l'intestazione è una perdita (`LossReason::Formula`), alla sua Cell, salvo con `values_only`.
- **JSON Lines** (`export::json_lines`): `{"Cliente": "Ada", "Totale": 12.5}`, un oggetto per riga dello Sheet, ognuno su una riga del file che finisce con LF.
- **TSV** (`export::tsv`): UTF-8 senza BOM, i campi separati da tabulazioni, le righe finite da CR LF. Un campo va fra virgolette con le regole di scrittura del csv (§9.4): con una tabulazione, un ritorno a capo o una virgoletta, con uno spazio a un estremo, o primo del file che comincia con `ID` o `sep=`. Un testo si scrive com'è, anche se comincia con `=`; con `ExportOptions::escape_formulas`, spenta di default, ha un `'` davanti con la regola di `escapeFormulas` del csv (§9.4), che gli altri formati ignorano. Vale anche per la riga dei nomi, per i nomi che vengono da un'intestazione String: il nome di un'intestazione Number resta com'è (`-5`), e due nomi che con l'apostrofo diventano uguali si numerano come i doppi (`=x` e `'=x` danno `'=x` e `'=x_2`) (**Decisione dell'utente** ([Fase 11, 11.10h](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)). Vero e falso sono `TRUE` e `FALSE`; Cell vuota ed Error Value sono un campo vuoto. Con `header_row` la prima riga ha i nomi dei campi, anche se sotto non ce ne sono; se lo Sheet non ha colonne, o con `None`, ci sono solo le righe (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27): senza intestazione, solo i dati e non le lettere). Un U+FEFF all'inizio del primo campo del file, se il campo non va fra virgolette, in rilettura sarebbe preso per un BOM: è una perdita `LossReason::Character`, il Value è un campo vuoto e nel nome di un campo diventa `U+FFFD` (**Decisione dell'utente** ([Fase 11, 11.11 R6](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)).
- **Markdown** (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)): il titolo `## Nome` di uno Sheet c'è sempre, anche se non ha righe da esportare; se ha colonne c'è anche la tabella, con la sola intestazione. UTF-8 senza BOM, righe finite da LF; una riga vuota dopo il titolo e una prima del titolo seguente. La tabella è quella di GitHub Flavored Markdown, `| Cliente | Totale |` e sotto `| --- | --- |`: la prima riga ha i nomi dei campi, e con `None` le lettere delle colonne. Vero e falso sono `TRUE` e `FALSE`; Cell vuota ed Error Value sono un campo vuoto. In un testo, in un nome di campo e nel titolo un ritorno a capo (CR LF, LF o CR) è `<br>`, e hanno `\` davanti `\`, `` ` ``, `*`, `_`, `[`, `]`, `<`, `&`, `~`, `|`, nel titolo anche `#`; un `_` fra due lettere o cifre resta com'è. Gli spazi agli estremi, le tabulazioni e gli altri caratteri di controllo si scrivono come sono.
- **XML** (`export::xml`, [#645](https://github.com/zen-sol/cellstream/issues/645)): `<sheet name="Ordini">`, poi `<row number="2">` per ogni riga dello Sheet, col numero che mostra Excel, da 1, e in ogni riga un `<value name="Totale" type="number" formula="=B2*C2">12.5</value>` per campo, `formula` solo nelle Cell che ne hanno una. UTF-8 senza BOM e senza dichiarazione XML; `<sheet …>`, ogni `<row>` intera e `</sheet>` stanno ognuno su una riga del file che finisce con LF, anche senza righe. I `type` sono `string`, `number`, `null` (elemento vuoto, `<value name="Note" type="null"/>`), `boolean` (`true`, `false`), `date`, `datetime`, `duration`. Un carattere che XML 1.0 non tiene diventa `U+FFFD` nel nome di uno Sheet o di un campo (e due nomi che diventano uguali si numerano come i doppi); un Value che ne ha uno è `null`; una Formula che ne ha uno non si scrive. Sono perdite: `LossReason::Character` per nomi e Value, `LossReason::Formula` per la Formula (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27): i `type`, i caratteri e che si contino).
- **SQL** (`export::sql`, [#645](https://github.com/zen-sol/cellstream/issues/645)): un `INSERT INTO tabella (colonne) VALUES (…);` per riga dello Sheet, tutti fra `BEGIN;` e `COMMIT;`, che ci sono anche senza righe; nessun `CREATE TABLE`. UTF-8 senza BOM, righe finite da LF. `Database` è `MySql` (anche MariaDB), `PostgreSql` o `Sqlite`; con `None` come `header_row` le colonne non si nominano. Vero e falso sono `TRUE` e `FALSE` (SQLite dalla 3.23), Cell vuota ed Error Value `NULL`, i Number com'è in csv, date e Duration testi fra apici.
  - **Nomi**: fra `` ` `` in MySQL, fra `"` negli altri, raddoppiati dove il nome li ha. `table` è un nome solo, anche con un punto; uno vuoto, o con un carattere che il database non tiene in un nome, è `Usage`. Due nomi di campo uguali salvo le maiuscole sono doppi, col confronto dei nomi degli Sheet: `Totale`, `totale_2` (**Decisione dell'utente** ([#645](https://github.com/zen-sol/cellstream/issues/645), 2026-12-27)).
  - **Limiti dei nomi**: `table` e i nomi di campo si scrivono interi, qualunque sia la lunghezza o l'ultimo carattere, e il database può non accettarli. MySQL e MariaDB rifiutano un nome di più di 64 caratteri (non byte) o con uno spazio finale; PostgreSQL lo tronca a 63 byte con un avviso, in `CREATE` e in `INSERT` allo stesso modo, quindi due nomi uguali nei primi 63 byte sono un errore, e accetta lo spazio finale; SQLite non ha questi limiti. Provato con MySQL 8.0, MariaDB 10.11 e PostgreSQL 16 (**Decisione dell'utente** ([#827](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)).
  - **Testi**: fra `'`, raddoppiato. In MySQL `\`, NUL, LF, CR e U+001A sono `\\`, `\0`, `\n`, `\r`, `\Z`. I client `mysql` e `sqlite3` fanno di un CR LF dentro un testo un LF, perciò in SQLite un testo con un CR o un NUL è `replace(replace(replace('…', '\r', char(13)), '\0', char(0)), '\-', '\')`, con `\-` al posto di ogni `\`.
  - **Caratteri**: PostgreSQL non tiene un NUL, e il Value che ne ha uno è `NULL`; nel nome di un campo un NUL, e in MySQL un carattere oltre U+FFFF, diventa `U+FFFD`, come in XML. Sono perdite, `LossReason::Character`.
  - **Sessione**: prima di `BEGIN;` il file la prepara, così un testo ostile non esce dai suoi apici con nessuna impostazione. MySQL: `SET NAMES utf8mb4`, `NO_BACKSLASH_ESCAPES` tolto da `sql_mode`, e due righe che fermano con un errore, prima di ogni dato, un client `mysql` partito in GBK, GB 18030, Big5 o Shift-JIS, che troverebbe gli apici nel posto sbagliato ed eseguirebbe un `\!` del file. PostgreSQL: `client_encoding` UTF8 e `standard_conforming_strings` acceso. Provato con MySQL 8.0, MariaDB 10.11, PostgreSQL 16 e SQLite 3.45.

**Conversion** (decisioni dell'utente, [Fase 11, 11.7b](https://github.com/zen-sol/cellstream/issues/827), [#473](https://github.com/zen-sol/cellstream/issues/473)):

- **`convert_path`** copia ogni foglio di lavoro con la sua visibilità, Value (coi tratti dei Rich Text, §5.1), Formule, Style, larghezze delle colonne (anche quella di default, §5.4) e celle unite, più il font Normal e le Document Properties. Il formato di `to` è quello di `create_path`: l'estensione, o `WriteOptions::format`. Sorgente e destinazione uguali danno `Usage`, comunque sia scritto il percorso. Come con `create_path`, `to` non contiene mai un file parziale, e se la Conversion fallisce resta com'era.
- **Sorgente con password**: la destinazione vuole la sua (`WriteOptions::password`), o `remove_password`; altrimenti è `Usage` (§9.5).
- **Due passate per Sheet**: le celle unite si leggono dopo l'ultima riga e si scrivono prima della prima, quindi ogni Sheet si legge due volte, a memoria costante; da o verso un csv una volta sola.
- **Perdite**: di default la Conversion va avanti, tiene i Value e dà un `ConversionReport`, con le perdite contate per motivo e le prime 10 di ognuno, con lo Sheet, la Cell e la causa. Con `strict` la prima perdita è l'errore.
- **Contenuti non letti nel resoconto** (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), [#835](https://github.com/zen-sol/cellstream/issues/835), 2026-12-25)): ciò che nessun Reader dà si perde sempre, e sta in un elenco a parte, `ConversionReport::unread_contents()`, quello del Reader della sorgente (sopra). Si contano sempre, anche se la Conversion dura un po' di più, e prima che il file nuovo prenda il posto di quello vecchio. Se una parte da contare è rotta o manca la Conversion non si ferma, nemmeno con `strict`, e `ConversionReport::unread_contents_incomplete()` dice che il conteggio è incompleto (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), 2026-12-25)). L'elenco tiene allora ciò che si è potuto contare, e `is_empty()` è falso anche se è vuoto, perché non si può dire che non si è perso niente (**Decisione dell'utente** ([Fase 11, 11.7f](https://github.com/zen-sol/cellstream/issues/827), 2026-12-26)). `strict` non dà errore per questi; `is_empty()` è vero solo se manca anche questo elenco e il conteggio è completo.
- **Formule**: una che la destinazione rifiuta, o che non si legge, lascia il suo Value, ed è una perdita. Così anche (decisione dell'utente, [Fase 11, 11.7c](https://github.com/zen-sol/cellstream/issues/827)) una che usa un nome definito, che non si riscrive e in Excel darebbe `#NAME?` (`UnsupportedReference`), e una che cita uno Sheet che la destinazione non ha, per esempio un foglio grafico saltato (`MissingSheet`, con la Cell, invece dell'errore di `finish`). Così anche una che chiama un nome che cellstream non conosce, `=MiaFunzione(A1)` (`UnavailableFunction`): dal testo una `LAMBDA` con un nome, che non si copia, non si distingue dalla funzione di una macro o di un componente aggiuntivo. Vale per ogni nome fuori dalle liste di §9.1, tranne uno che comincia con `_xlfn.`, in ogni combinazione di maiuscole: è una funzione di Excel che la tabella delle future function non ha, come `_xlfn.XMATCH`, e si copia verso xlsx e ods (in ods come `COM.MICROSOFT.XMATCH`, §9.3); un xls la rifiuta, ed è una perdita (decisioni dell'utente, [Fase 11, 11.7c](https://github.com/zen-sol/cellstream/issues/827), 2026-12-25). Un parametro di `LET` o `LAMBDA` nel suo ambito non è un nome definito né sconosciuto. `values_only` scrive i Cached Result al posto delle Formule, che allora non sono perdite.
- **Value**: uno che la destinazione non tiene (un carattere di controllo, una data prima del 1900, un testo troppo lungo, una Cell con un valore o una Formula oltre la griglia) e un nome di Sheet che non accetta sono un errore: mai un dato cambiato o tagliato di nascosto. Fa eccezione la stringa vuota, che ogni Writer scrive come Cell Empty (§9.1): in una Conversion diventa Empty senza perdita, anche con `strict` (**Decisione dell'utente** ([Fase 11, 11.11 R6](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)). Una Cell col solo Style oltre la griglia della destinazione si salta, come le righe che così restano vuote, e non è una perdita, nemmeno se la destinazione rifiuta il suo Style (**Decisione dell'utente** ([Fase 11, 11.11 R1](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)). Verso csv si salta ovunque stia, come nell'Export: non dà campi né righe vuoti (§9.4; **Decisione dell'utente** ([Fase 11, 11.11 R2](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27)).
- **Error Value** (decisione dell'utente, [Fase 11, 11.7c](https://github.com/zen-sol/cellstream/issues/827)): uno che la destinazione non scrive (§5.1: `#CALC!` e `#SPILL!` in xls, xlsx e ods, `#GETTING_DATA` in ods) diventa `#VALUE!`, come il `<v>` di ripiego di Excel, ed è una perdita; se è un Cached Result la Formula resta.
- **Style**: di uno che la destinazione rifiuta la Cell perde il Number Format e tiene il resto, o tutto se non basta; è una perdita, contata una volta per Style alla prima Cell che lo usa. Con `StyleFidelity::Strict` è un errore. Uno Style approssimato non è nel resoconto; `strict` accende anche `StyleFidelity::Strict`, e allora un'approssimazione è un errore.
- **Tratti di un Rich Text** (decisione dell'utente, [Fase 11, 11.9e](https://github.com/zen-sol/cellstream/issues/827), 2026-12-26): si copiano. Se la destinazione rifiuta il `Font` di un tratto, la Cell tiene il testo senza nessun tratto, ed è una perdita fra gli Style, contata a ogni Cell; con `StyleFidelity::Strict`, e quindi con `strict`, è un errore.
- **Celle unite**: un intervallo che la destinazione rifiuta si salta, i Value restano, ed è una perdita.
- **Larghezze**: quelle oltre la griglia della destinazione si ignorano e non sono perdite.
- **Font Normal**: resta quello della sorgente (§5.4), a meno che `WriteOptions::normal_font` ne scelga un altro; se chi chiama dà solo il nome o solo la dimensione, l'altra parte è quella della sorgente (decisione dell'utente, [Fase 11, 11.11 R5](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27). Se la destinazione lo rifiuta (un nome oltre 31 caratteri o una dimensione fuori da 1-409 punti, da ods a xlsx o xls) vale quello del suo formato, ed è una perdita fra gli Style, senza posizione; con `StyleFidelity::Strict`, e quindi con `strict`, è un errore, come per uno Style rifiutato (decisione dell'utente, [Fase 11, 11.7c](https://github.com/zen-sol/cellstream/issues/827), 2026-12-25). Uno scelto da chi chiama e rifiutato è sempre un errore. Se chi chiama ne dà una parte sola e la destinazione rifiuta l'altra, presa dalla sorgente, la parte di chi chiama resta, l'altra è quella del formato, ed è la stessa perdita (un errore con `strict` o `StyleFidelity::Strict`; decisione dell'utente, [Fase 11, 11.11 R5](https://github.com/zen-sol/cellstream/issues/827), 2026-12-27).
- **Document Properties**: quelle date in `WriteOptions::properties` sostituiscono una per una quelle della sorgente, quelle in `custom` per nome senza badare alle maiuscole, le altre restano; una stringa vuota conta come data. Se quelle della sorgente non si leggono o la destinazione le rifiuta si scrivono solo quelle date, ed è una perdita; se la destinazione rifiuta quelle date è un errore.
- **Sheet**: quelli che non sono `Worksheet` si saltano e sono perdite; un Workbook senza fogli di lavoro dà `Usage`.
- **Visibilità** (**Decisione dell'utente** ([Fase 11, 11.7a](https://github.com/zen-sol/cellstream/issues/827), [#473](https://github.com/zen-sol/cellstream/issues/473), 2026-12-25)): si copia. Se nessun foglio di lavoro è visibile, per esempio perché l'unico foglio visibile è un grafico, il primo copiato diventa visibile, ed è una perdita (`Visibility`); lo è anche uno Sheet molto nascosto verso ods, che lo scrive nascosto (§9.3). Verso csv non c'è niente da perdere.
- **Sheet attivo** (decisione dell'utente, [Fase 11, 11.12a](https://github.com/zen-sol/cellstream/issues/827), 2026-12-26): resta lo stesso; se è nascosto, o non si copia perché è un grafico, diventa attivo il primo Sheet visibile. Non è una perdita, e `strict` non si ferma: nessun dato va perso, e il grafico saltato è già nel resoconto fra gli Sheet.
- **Riquadri bloccati** (decisione dell'utente, [Fase 11, 11.12b](https://github.com/zen-sol/cellstream/issues/827), 2026-12-26): si copiano. Verso un xls un blocco oltre 65535 righe o 255 colonne si lascia via, tutto, e verso un csv anche: non è una perdita, e `strict` non si ferma, perché nessun dato va perso (risposta dell'utente, 11.12b, 2026-12-26).
- **Orientamento di stampa** (decisione dell'utente, [Fase 11, 11.12d](https://github.com/zen-sol/cellstream/issues/827), [#832](https://github.com/zen-sol/cellstream/issues/832), 2026-12-26): si copia solo se il file lo dice, sempre su A4 (§9.0). Verso un csv si lascia via: non è una perdita, e `strict` non si ferma (risposta dell'utente, 11.12d, 2026-12-26).
- **Verso csv** (§9.4) si scrive un solo Sheet: quello di `csv_sheet`, per indice o nome (`Usage` se non c'è o non è un foglio di lavoro), altrimenti il primo foglio di lavoro visibile, o il primo se sono tutti nascosti.
- **Da csv**: un file con estensione `.csv` il cui contenuto non è xls, xlsx o ods si legge come csv, senza dichiararlo; `open_path` non cambia.
