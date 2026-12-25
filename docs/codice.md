# Mappa del codice

Chi possiede cosa nel Core, per riusare invece di riscrivere. Nella Fase 6, 12 dei 16 punti Standards della review erano copie di codice che esisteva già per un altro formato: tokenizer, parser di lunghezze e di ore, risalita dei parent, visite dell'AST, Document Properties, costanti ([#357](https://github.com/zen-sol/cellstream/issues/357), R3–R9).

Prima di scrivere un parser, una tabella, una costante o un helper, si cerca qui il tema. Se c'è, si usa o si estende quel modulo. Se si crea qualcosa che un altro formato potrà usare, si aggiunge una riga qui nella stessa PR.

L'elenco completo dei moduli, con la prima riga della loro doc, si ottiene con `grep -m1 '^//!' -r crates/cellstream/src`.

## Core (`crates/cellstream/src`)

| Tema | Dove |
|---|---|
| Limiti della griglia di xlsx e ods (`MAX_ROW`, `MAX_COLUMN`, `GRID`) e il tipo `Grid` di celle unite e larghezze | `grid.rs`; quelli di xls (`GRID`) in `xls/sheet.rs`, le colonne e le righe delle Formule di xls (`COLUMNS`, `ROWS` da `xls::sheet::MAX_ROW`) in `xls/formula/compiler.rs`, usate anche dal decompilatore |
| Lunghezza massima di una String e di una Document Property (`MAX_STRING_UNITS`), il suo controllo nei Writer xls e xlsx (`check_string_units`) | `value.rs` |
| Tipi dei record di xls (`kind::BOF`, `kind::CONTINUE`…), anche per i test fuori da `xls/` | `xls/record.rs`, riesportato da `xls.rs` |
| Container CFB: writer (`write_container`) e lettore (`CompoundFile`, `find_stream`, `StreamReader` con `Read` + `Seek` su uno stream), costanti di [MS-CFB] (`ENDOFCHAIN`, `CFB_SIGNATURE`…, gli offset dei campi `header_field::*` ed `entry_field::*`, i tipi `object_type::*`), confronto dei nomi senza maiuscole (`compare_names`, `upper`) | `cfb.rs` |
| Stringhe di BIFF8 ([MS-XLS] 2.5.240, 2.5.294): gli encoder (`xl_unicode_string`, `short_xl_unicode_string`) | `xls/record.rs`; i decoder, coi caratteri che continuano nei Continue (`strings::{short_xl_unicode_string, xl_unicode_string, xl_unicode_rich_extended_string}`), e i caratteri di un buffer già letto (`extend_units`, la flag `HIGH_BYTE`, usati anche da `link_table` e dal decompilatore delle Formule per `PtgStr`) in `xls/strings.rs` |
| Costanti degli stili di xls condivise fra reader e writer (`DEFAULT_XF`, `FIRST_PALETTE_ICV`, `ICV_FONT_AUTO`, `ICV_FOREGROUND`, `ICV_BACKGROUND`, bit e pesi dei Font `BOLD`, `NORMAL_WEIGHT`, `ULS_*`, bit e posizioni dell'XF `LOCKED`, `ALC`, `DG_*`, `ICV_*`, `FLS`…); le tabelle valore ↔ codice `H_ALIGNS`, `V_ALIGNS`, `BORDER_STYLES`, lette con `decode` e scritte con `encode` (una variante nuova va aggiunta alla tabella: `encode` non è un match esaustivo) | `xls/stylesheet.rs`; la dimensione della palette è `DEFAULT_PALETTE.len()` di `color.rs` |
| Costanti di xls condivise fra reader e writer: versione, tipi e lunghezza della testa del BOF (`BIFF8`, `GLOBALS`, `WORKSHEET`, `BOF_HEAD`) in `xls/container.rs`; il `cch` del `SupBook` dello stesso Workbook e di quello di add-in (`SELF_REFERENCING`, letto in `link_table.rs` e scritto in `links.rs`, e `ADD_IN`) in `xls/link_table.rs`; il `FormulaValue` di una Cached Result (`NOT_A_NUMBER`, `STRING_RESULT`…) e i codici degli Error Value (`error_code`, `error_value`), i bit di un `RkNumber` (`RK_X100`, `RK_INT`) e un Number come `RkNumber` (`rk_number`) in `xls/cell.rs`; il code page UTF-16 (`CP_WINUNICODE`) in `xls/summary_information.rs` | vedi a sinistra |
| Errori: costruttori comuni, fra cui quelli degli errori `Usage` dei Reader e dei Writer con lo stesso testo per ogni formato (`Error::no_sheet`, `no_selected_sheet`, `no_sheet_to_finish`, `rows_out_of_order`, `columns_out_of_order`, `merges_before_last_row`, `unknown_style`), un errore posto in una parte sola (`Error::at_part`, `Location::in_part`), Reader o Writer avvelenato dopo un errore (`Poison`), un conteggio nell'intero di un campo del file o `LimitExceeded` che lo nomina (`fit`), l'errore del testo di una Formula col motivo e la posizione (`Error::invalid_formula`, `Error::in_formula`; la posizione viene dall'`At` di ogni `Operand` dell'AST, e `check` di `formula.rs` la mette) | `error.rs` |
| Formato dichiarato nelle opzioni contro quello di un Reader o Writer (`Format::check_declared`) | `lib.rs` |
| Le opzioni comuni a `ReadOptions` e `WriteOptions` (Memory Budget, directory temporanea, formato, csv), in `options.common` (`CommonOptions`); un'opzione nuova di entrambi va qui, coi due builder pubblici | `options.rs` |
| Lettori comuni: lo Sheet scelto per indice o nome (`find_sheet`), lo Sheet senza righe perché non è `Worksheet` (`without_rows`), le righe possedute di ogni lettore (`LendRows` sotto `Rows`), le larghezze per intervalli di colonne (`ColumnWidths`, `WidthRange`) ordinate con il primo sovrapposto (`sort_widths`) | `reader.rs` |
| Conversione in una chiamata (`convert_path`): le due passate per Sheet (`copy_sheet`), gli Style del Reader registrati nel Writer (`copy_styles`), le Formule rifiutate di una riga (`RowCopy`), il font Normal e le Document Properties della sorgente dove le opzioni non ne danno (`create_target`, `DocumentProperties::or`), le perdite contate nel Memory Budget (`LossLog`): un motivo nuovo è una variante di `LossReason` e una chiamata a `LossLog::add` | `convert.rs` |
| Riga corrente dei lettori riusata da riga a riga (`RowBuffer`, con l'identità del Reader negli `StyleId`, `Owner` di `style.rs`), la Formula come la tiene il file (`FormulaSource`), chi traduce quella tenuta in byte quando la si chiede (`Translate`, implementato da `xls::formula::FormulaMasters`), lo spostamento di una Formula condivisa (`Shift`), tipo e intervallo di una Formula matrice (`RowBuffer::set_array`, sull'ultima Cell della riga) | `row.rs` |
| Tipo e intervallo di una Formula matrice in scrittura (`ArrayKind`, `CellInput::check_array` contro la griglia del formato) | `value.rs` |
| Codice di un Error Value accettato da un formato (`ErrorValue::written_code`); un Number che ogni Writer può scrivere, né NaN né ±∞ (`check_finite`), e non subnormale per xls e xlsx (`check_normal`) | `value.rs` |
| Tipi Date del modello, senza fuso (`Date`, `DateTime`, `Duration`) | `date.rs`; il seriale in `serial.rs` |
| Date ISO 8601 e W3CDTF dei lettori (`iso8601::date`, `time`, `instant`) e durate (`duration`) | `iso8601.rs`; in scrittura `Timestamp::w3cdtf` in `properties.rs` |
| Serial del 1900 Date System; i secondi di un giorno, di un'ora e di un minuto (`SECONDS_PER_DAY`, `SECONDS_PER_HOUR`, `SECONDS_PER_MINUTE`), secondi non negativi in ore, minuti e secondi (`clock`); il seriale di una Date, DateTime o Duration da scrivere col suo Number Format di default (`date_serial_and_format`, per i Writer xls e xlsx, e per quello ods quando il Number Format è di un altro tipo); i giorni di una Duration (`duration_serial`, anche per le negative in ods); in lettura il Value di un seriale (`serial_value`) e di una data scritta come testo in un xlsx Strict (`text_date_value`) | `serial.rs` |
| Number come testo (`<v>`, ods, csv) | `number_text.rs` |
| 2^53, oltre cui un intero non è un `f64` esatto (`MAX_EXACT_INTEGER`), anche per gli `int` del Binding | `csv.rs` |
| Interi little-endian letti a un offset di un buffer dei formati binari (CFB, lettore ZIP, record di xls, property set): `u16_at`, `u32_at`, `u64_at` per gli offset costanti, `get_u16`, `get_u32` (`None` oltre la fine) per quelli del file | `le.rs` |
| Cifre esadecimali lette da un file | `hex.rs` (`from_str_radix` è vietato in `clippy.toml`) |
| Colori: palette indicizzata, temi | `color.rs` |
| La parte Theme (`read_theme`, `ThemeColors`), anche quella dentro il record `Theme` di xls (`xls/theme.rs`, col tema di Office 2007) | `xlsx/stylesheet.rs` |
| I record `XFCRC` e `XFExt` di xls (colori esatti, rientro oltre 15) e `MsoCrc32Compute` di [MS-OSHARED] | `xls/xf_ext.rs` |
| Number Format: validazione, tokenizer (`Token`), colori `[Red]`… (`COLORS`), un numero di condizione (`is_condition_number`) e se Excel apre un file che lo ha (`excel_holds`), gli operatori Excel/ODF (`OPERATORS`) e le condizioni di default delle sezioni (`DEFAULT_CONDITIONS`), i limiti (`MAX_LEN`, `MAX_COUNT` per i conteggi letti da ods) | `number_format.rs`; ↔ data style ods in `number_format/ods.rs` e `from_ods.rs` |
| Number Format e date: cosa mostra un formato di un seriale, Date, DateTime o Duration (`date_kind`, `DateKind` di `serial.rs`), `m`/`mm` minuto o mese (`is_minute`); gli ID predefiniti (`built_in_format`, `built_in_date_kind`, `FIRST_CUSTOM_FORMAT`), quelli di default di Date, DateTime e Duration (`DATE_FORMAT`, `DATE_TIME_FORMAT`, `DURATION_FORMAT`) | `number_format.rs` |
| Style: modello e registro deduplicato dei Writer, un `Color` dal testo `#RRGGBB` o `#RGB` (`FromStr`), nome di un font di xls e xlsx (`MAX_FONT_NAME`), la rotazione e il testo verticale letti dal campo comune di xls (`trot`) e xlsx (`textRotation`) (`rotation_field`), lo Style letto come differenza dal default del Workbook completato coi valori neutri (`with_neutrals`, `difference`) | `style.rs`; ↔ ods in `style/ods.rs` e `from_ods.rs` |
| Cell Format (XF) dei Writer xls e xlsx: la tabella deduplicata dei Cell Format con quelli delle date derivati alla prima Date senza Number Format (`CellFormatTable`, `CellFormatLookup`, `add_date_cell_format`, `next_index`, sul trait `CellFormat` di ogni formato) e i Number Format custom con il loro ID (`CustomFormats::plan`, `add`); i nomi `xf` restano dentro i moduli di xls e xlsx | `style/cell_formats.rs`; usati da `xls/styles.rs` e `xlsx/styles.rs` |
| Larghezze delle colonne in caratteri: controllo delle `SheetOptions` su un `Grid` (`check_options`), una larghezza di default in caratteri interi (`base_width_pixels`), e tutto ciò che dipende dalla Maximum Digit Width del font Normal, metodi di `DigitWidth` (`of` dal nome e dalla dimensione del font, `of_font` dal font che ogni Reader tiene in `normal_font`): caratteri ↔ pixel, la larghezza standard e la massima, i pixel di una larghezza com'è scritta in xlsx e xls (`stored_width_pixels`) e, al contrario, i pixel in 1/256 di carattere da scrivere (`width_256ths`) | `columns.rs`; in ods `ods/columns.rs` |
| Celle unite del foglio in scrittura di xls, xlsx e ods, contate nel Memory Budget con l'indice delle sovrapposizioni; se due intervalli hanno una Cell in comune (`intersects`) | `merges.rs` |
| Intervalli delle Formule matrice dello Sheet in scrittura di xls, xlsx e ods (`ArrayRanges`): la Cell in un intervallo, le matrici e le celle unite che non ne dividono una | `arrays.rs` |
| Notazione A1: lettere di una colonna (`column_name`), un `CellRange` come `A1:C2` (`Display`, `FromStr`), un riferimento come `B5` anche del reader xlsx (`parse_cell`) | `error.rs`, `range.rs` |
| Regola dei nomi degli Sheet, coi caratteri vietati (`NOT_IN_SHEET_NAME`, anche per il parser delle Formule); confronto senza maiuscole (`same_sheet_name`) e la sua chiave per insiemi e mappe (`sheet_name_key`) | `sheet_name.rs` |
| Document Properties: modello e validazione; i campi in una sola lista (macro `document_properties!`, che genera la struct, `Field`, `Field::ALL` e gli accessori `of`/`slot`): una proprietà nuova è una riga lì, poi le tabelle dei formati (`Layout`, Summary Information di xls); le proprietà personalizzate lette (`CustomProperties`: il primo di due nomi uguali, il Memory Budget) | `properties.rs`; `docProps/core.xml` e `docProps/app.xml` in `xlsx/core.rs`, `docProps/custom.xml` in `xlsx/custom.rs`, i due stream di xls in `xls/summary_information.rs`; parti XML (`core.xml`, `app.xml`, `meta.xml`) con una tabella `Layout` per formato e il namespace Dublin Core (`DC_NS`) in `properties/xml.rs` |
| Formule: AST, visite (`walk`, `walk_mut`), parser canonico col tetto di annidamento (`MAX_NESTING`, anche per il decompilatore di xls), un nome di [MS-XLSX] 2.2.2 (`is_name`), se una chiamata senza prefisso è di una funzione nota, future comprese (`is_known_function` in `formula/parser.rs`), il prefisso di una future function (`FunctionPrefix`, il testo in `FunctionPrefix::text`), le funzioni che possono dare un riferimento (`REFERENCE_FUNCTIONS` in `formula/ast.rs`, anche per la classe dei token del compilatore di xls) | `formula.rs`, `formula/ast.rs`, `formula/parser.rs` |
| Formule dei Writer: il testo di xlsx e ods con gli Sheet citati (`xlsx_text`, `ods_text` → `WrittenFormula`; xls in `xls/formula/compiler.rs`), gli Sheet citati (`cited_sheets`) e il loro controllo a `finish()` (`CitedSheets`) | `formula.rs`, `cited_sheets.rs` |
| Token delle Formule di xls ([MS-XLS] 2.5.198.25): il primo byte di ogni Ptg (`REF`, `AREA_3D`, `ATTR_SUM`, `MISS_ARG`…), la classe (`CLASS`, `CLASS_REFERENCE`, `CLASS_VALUE`, `CLASS_ARRAY`, `TYPE`, `UNCLASSED`) e i bit di `ColRelU` (`COLUMN`, `COLUMN_RELATIVE`, `ROW_RELATIVE`), per il compilatore e il decompilatore | `xls/formula/ptg.rs` |
| Formule dei lettori: testo del file → Canonical Formula Syntax (`from_xlsx`, `from_ods`; l'AST decompilato da xls con `canonical_read`), con le riscritture della lettura (`to_spills_and_singles` per `#` e `@`); per il decompilatore di xls il nome di una funzione (`xls_function_name`) e gli apici del nome di uno Sheet (`needs_quotes`) e il prefisso intero, `None` se il parser non lo rilegge nemmeno fra apici (`sheet_prefix`) | `formula.rs` |
| Nomi localizzati delle funzioni dell'Analysis ToolPak → inglese (`english`, la tabella `add_in_names.txt`) | `xls/add_in_names.rs` |
| Formule: ambito dei parametri di `LET` e `LAMBDA` (`Parameters`, `Arguments`, prefissi `_xlpm.`, l'unico che si scrive, in `PREFIX`, e `xlpm.`, solo letto, in `PREFIXES`; `_xlop.` dei facoltativi in `OPTIONAL_PREFIX`), uno per emettitore, lettura e controlli; la visita dei nomi con l'ambito (`walk_names`) | `formula/scope.rs`, `formula.rs` |
| Formule: testo per formato (`Dialect`: canonico, xlsx, ods) | `formula/emit.rs`; OpenFormula → AST in `formula/open_formula.rs` |
| Formule di ods: il testo OpenFormula di un attributo dopo il suo prefisso, risolto per URI (`open_formula`), per `table:formula` e per la `style:condition` dei data style (`number_format/from_ods.rs`) | `ods/sheet.rs` |
| XML in scrittura (escape, caratteri validi) | `xml.rs` |
| XML in lettura (pull parser, prefisso risolto per URI con `Element::prefix_is`; il tetto degli elementi aperti `MAX_DEPTH`; un elemento tenuto dopo il suo evento `OwnedElement`; i figli semplici, `<text:p/>` o `<text:p>…</text:p>`, saltati senza un evento quando il chiamante non ne ha bisogno, `XmlReader::skip_plain_children`; nome e attributi di un elemento, dell'evento o tenuto, col trait `Attributes`; più attributi in un giro solo con `Element::attributes`, per gli elementi che si ripetono a ogni Cell; un xsd:boolean, `xsd_boolean`, e in un attributo di xlsx `flag` di `xlsx.rs`; un booleano di ODF fuori da `office:boolean-value`, `odf_boolean`) | `xml_reader.rs` |
| Namespace ODF, tutti (`OFFICE_NS`, `TABLE_NS`, `OF_NS`, `MANIFEST_NS`, `META_NS`…; `STYLE_NS`, `FO_NS`, `NUMBER_NS`, `SVG_NS`, `CSS3T_NS`, `LOEXT_NS` condivisi fuori da `ods/`), anche per i namespace che il Writer dichiara; xlsx in `xlsx/package.rs` | `ods.rs` |
| Pacchetto ods: il media type di un foglio di calcolo per `mimetype`, il manifest e i mimetype letti (`MEDIA_TYPE`, la macro `media_type!` per `concat!`), l'errore `Corrupt` del lettore con la sua Location (`corrupt`, l'unico modo di costruirlo; `meta.rs` lo adatta al `Layout`), i byte stimati di uno stile o di una font face (`ENTRY_ESTIMATE`) | `ods.rs`; il nome `N-suffisso` dei data style di default del Writer in `DefaultKind::data_style_name` (`ods/writer.rs`) |
| Pacchetto xlsx: namespace, i tipi delle relazioni (`OFFICE_DOCUMENT_REL`, `WORKSHEET_REL`, `STYLES_REL`…), i nomi delle parti (`WORKBOOK`, `WORKBOOK_RELATIONSHIPS`, `CONTENT_TYPES`, `PACKAGE_RELATIONSHIPS`…), il pezzo delle copie verso lo ZIP (`CHUNK`, 64 KiB) | `xlsx/package.rs` |
| xlsx Strict in lettura: un namespace (`transitional_namespace`, usato da ogni confronto di `xml_reader.rs`) e un tipo di relazione (`transitional_relationship`) letti come Transitional | `xlsx/strict.rs` |
| `ST_Xstring` di xlsx (`_xHHHH_`): scrittura (`push_xstring`) e lettura (`decode_xstring`) | `xlsx/xstring.rs` |
| Tabelle valore ↔ testo degli enum degli stili di xlsx (`BORDER_STYLES`, `H_ALIGNS`, `V_ALIGNS`), per reader e writer | `xlsx/stylesheet.rs` |
| Codici degli Error Value nella lingua di LibreOffice letti da un ods (`error_value`) | `ods/error_codes.rs` |
| Lunghezze e percentuali ODF (`Length`, `is_percent`) e catena dei parent degli stili (`Parents`) | `ods/length.rs`, `ods/parents.rs` |
| ZIP in scrittura (il tetto di un'entry scritta a pezzi `MAX_ENTRY_LEN`; le costanti di APPNOTE anche per il lettore: `STORED`, `DEFLATED`, `FULL_32`, `ZIP64_EXTRA`, le firme `signature::*`; un deflate compresso prima dell'archivio `Deflated`; il flusso deflate compresso su un altro thread `DeflateWriter`) e in lettura (un'entry decompressa su richiesta `ZipEntry`; la chiave che confronta i nomi delle parti, `part_key`); nei test unitari uno ZIP in memoria (`zip_source::tests::zip`, `zip_of` con il metodo per entry) | `zip_archive.rs`, `deflate.rs`, `zip_source.rs` |
| Processo a cui appartiene un Writer (`Process`; `Owned` attorno a ogni sink o file temporaneo che un Writer scrive; l'errore che `Error::io` riporta così com'è, `OtherProcess`); nei test unitari il figlio di un `fork` (`process::tests::in_a_child`) | `process.rs` |
| Memory Budget, con il default e il minimo pubblici (`DEFAULT_MEMORY_BUDGET`, `MIN_MEMORY_BUDGET`); i byte che una struttura tiene nel budget (`Charge`: `add`, `give_back`, `clear`), e l'unico modo di contare un buffer che cresce, raddoppiando con `grown` e contando prima di crescere (`Charge::push`, `push_str`, `reserve`, `reserve_str`, `push_str` come chiusura per chi scrive a pezzi `Charge::pusher`, e per una `HashMap` `Charge::insert`, con la tabella di hashbrown di `buckets` e `table_bytes`: un calcolo a mano con `grown` e `size_of` non si scrive; l'unica eccezione è `StringStore::reserve` di `string_store.rs`, che oltre i suoi limiti ripiega sulla misura esatta e manda le stringhe su disco invece di dare errore); un buffer che smette di crescere passa la sua `Charge` a un'altra con `Charge::absorb`; i byte sullo heap degli Sheet citati da una Formula sono in `cited_sheets::bytes`; nei test unitari il budget minimo (`memory::budget`, l'unico; chi vuole il default scrive `DEFAULT_MEMORY_BUDGET`) | `memory.rs` |
| Helper dei test unitari di xls: un file di `tests/files/excel/` (`crate::reader::fixture`, anche per i test di `style/from_ods.rs`), uno stream di record (`xls::records::tests::stream`), un Compound File con lo stream `Workbook` (`compound_file` in `xls/reader.rs`, usato da `workbook` e `book`), i record `Lbl`, il nome di un add-in e i link letti da una lista di record (`link_table::tests::{lbl, add_in_name, links_of}`), lo stream diviso in record (`split_records`, da `tests/common/xls_records.rs`, incluso con `#[path]` come `xls::test_records`), il dump di formula-probes.xls coi token di Excel (`xls::formula::tests::{DUMP, dumped, excel, extra}`), le Formule di formula-spaces-dump.txt (`xls::formula::tests::spaces_dump`) | vedi a sinistra |
| Cell di xls fuori ordine: la passata sugli header (`cells_in_order`), i record che contengono Cell (`is_cell`) e l'ordinamento esterno (`CellSorter`) | `xls/cell_order.rs` |
| File temporanei (`TempFile`, con `read_at` per chi legge lo stesso file da più punti, il disco pieno dei test unitari `with_full_disk`); output su path con file nascosto | `temp.rs`, `output.rs` |
| Stringhe dei lettori, con spill su disco; nei test una stringa di 1.000 byte che nomina `i` (`long`), anche per `string_cache.rs` | `string_store.rs` |
| Cache di deduplicazione della SST dei Writer xlsx e xls, contata come la tiene malloc (blocchi, tabella che raddoppia, coi `buckets` di `memory.rs`); l'aggiunta di una stringa con i conteggi `unique` e `total` (`StringCache::add`, la scrittura propria di ogni formato in una chiusura) e l'errore del file temporaneo (`write_failed`); il tetto di 4 MiB di cache e deposito, `MemoryBudget::STRINGS_CAP` in `memory.rs` | `string_cache.rs` |
| Chiavi in ordine d'inserimento | `insertion_order.rs` |

I file generati (`formula/functions.rs`, `formula/ods_functions.rs`, `number_format/lcids.rs`, `xls/formula/functions.rs`, `ftab.rs`, e `THIRD-PARTY-LICENSES` di `crates/cellstream-php`) non si modificano a mano: li scrive `python -I scripts/generate.py`, e `scripts/check` controlla che coincidano con i generatori.

## Binding PHP (`crates/cellstream-php/src`)

Ogni modulo registra le sue funzioni e classi con un proprio `register(module)`: `wrap_function!` vuole il nome nudo della funzione, nello stesso modulo.

| Tema | Dove |
|---|---|
| Funzioni e costanti di PHP aggiunte ai bindings, con la firma fissata | `bindings.rs`; l'elenco in `.cargo/config.toml` |
| Un argomento scalare dichiarato convertito come in una funzione interna di PHP, secondo lo `strict_types` del file chiamante (`Coerced<T>`, §7.2): un nullable è `Coerced<Option<T>>`, un tipo unione un `Scalar` con la sua maschera (`SheetKey` di `sheet()`); nei PHPUnit le chiamate in modalità coercitiva passano da `tests/Coercive.php`, quelle strict da `tests/Strict.php`, e l'oracolo che le confronta con le funzioni interne di PHP è `tests/CoercionOracleTest.php`; il rifiuto degli argomenti con nome in un metodo variadico (`refuse_named_arguments`) | `coerce.rs` |
| Eccezioni: interfaccia, classi, file/riga/trace, classi SPL al MINIT (`spl`); un errore del Core nell'eccezione lanciata (`throw`, `previous` dell'avvelenato), un `io::Error` del Binding in `IoFailure` (`io`), un uso scorretto visto dal Binding in `InvalidUsage` (`usage`), un valore che il Binding non dà al Core in `InvalidValue` (`invalid_value`), un indice oltre quelli dell'API in `LimitExceeded` (`limit_exceeded`); un conteggio senza segno in `int` PHP saturato (`int`); `.or_throw()` su un `Result` del Core o di `io` (`OrThrow`); `\ValueError` e `\TypeError` di PHP (`value_error`, `type_error`); l'`\Error` di PHP di una proprietà `readonly` scritta, dal suo setter (`readonly`): nessun altro modulo costruisce un `PhpException` | `exception.rs` |
| Enum di §7 (`Format`, `SheetVisibility`, `StyleFidelity`, `Underline`, `BorderStyle`, `HAlign`, `VAlign`), con `From` dagli enum del Core e verso di essi (`from_core!` per tutti) | `enums.rs` |
| Date e intervalli: un `\DateTimeInterface` dell'utente tenuto come lo stesso oggetto (`Date`); un Timestamp in `DateTimeImmutable` in UTC (`Date::utc`) e all'inverso (`Date::timestamp`); Date e DateTime in `DateTimeImmutable` nel fuso di default con l'ora da parete (`wall_time`); una Duration in `DateInterval` (`interval`); all'inverso un `\DateTimeInterface` in DateTime con l'ora da parete (`date_time_of`) e una `DateInterval` in Duration (`duration_of`) | `dates.rs` |
| Oggetti valore `Cell` (con `Cell::read` per una Formula letta senza testo), `ErrorValue`, `DocumentProperties` (stringhe in `Bytes`, la struct del Core in `write`), `CsvOptions`; un array PHP tenuto com'è (`Array`); l'oggetto di uno `Zval` se è di una classe o interfaccia PHP per nome (`instance_of`); un oggetto di una classe dell'estensione tenuto come lo stesso oggetto (`Object<T>`); il tipo di ritorno di ogni getter, che rende ogni valore assegnato convertibile perché il setter lanci l'`\Error` di PHP (`Readonly<T>`, §7.2); una stringa PHP tenuta come byte, anche non UTF-8 (`Bytes`), per ogni stringa degli oggetti valore, di Style e del `$message` delle eccezioni; dei byte come testo o l'`InvalidValue` che nomina la proprietà (`utf8`); le Document Properties del Core con le date `DateTimeImmutable` in UTC (`DocumentProperties::read`); un Error Value del Core in `ErrorValue` (`From`) e all'inverso (`ErrorValue::write`); `CsvOptions` → `cellstream::CsvOptions` con il `\ValueError` di §9.4 (`read_options`, `write_options`) | `values.rs` |
| `Reader`: `open` con le opzioni, `$path` su `open_path`, stream o `spool`, il Reader del Core su `File` o `Stream` (`Source`, `each!`), aperto o `InvalidUsage` (`source`), `close`; la scelta di uno Sheet (`choose`, contata in `opened`, controllata da `check`), `sheets()` (`Sheets`), la riga successiva come lista PHP (`next_row`), che dà alle `Cell` il loro Style dalla cache per Reader (`style_of`, Q9) | `reader.rs` |
| `Writer`: `create` con il formato dall'estensione (`format_of`, su `Format::from_path` del Core), `addSheet` con `columnWidths` e `defaultColumnWidth`, `close`; `SheetWriter::addRow` con le chiavi ordinate e `at:`, una chiave in colonna (`column`, Q6), la riga successiva in `next_row`, un valore PHP in Value (`value_of`, §7.1) | `writer.rs` |
| `Sheet`, `rows()` e `cells()` (lo stesso `Rows`, con le righe mancanti, e la conversione della riga in `RowOf`); i metodi di `\Iterator` comuni a `Rows` e `Sheets`, che si comportano come generatori (`Generator`, `Generation`); una riga del Core in lista PHP con gli `StyleId` delle `Cell` (`values` per `rows()`, `cells` per `cells()`) e un Value in valore PHP (`value`, §7.1) | `sheet.rs` |
| Oggetti valore dello Style (`Style`, `Font`, `Borders`, `Border`) con `with()` e `without()`; uno Style del Core in oggetto PHP, `null` per il default (`Style::read`) | `style.rs` |
| Contatore globale della memoria nativa | `memory.rs` |
| INI `cellstream.*`: registrazione al MINIT (l'unica `startup_function`), lettura e validazione, i nomi una volta sola, il default del budget dal Core, con l'argomento con nome di `open` e `create` che vince (`memory_budget`, `temp_dir`) | `ini.rs` |
| `$path`: percorso o URL (`target`), `open_basedir` (`allowed_path`), i byte di una stringa PHP come percorso (`os_path`), lo stream di PHP come `Read`/`Write`/`Seek` (`Stream`, `seekable`), con i whence (`SEEK_SET`, `SEEK_CUR`, `SEEK_END`); l'unico modulo che chiama le funzioni degli stream | `stream.rs` |
| Hook dei test (feature `test-hooks`); un test PHPUnit che ne usa uno ha `#[Group('test-hooks')]`, perché il workflow del tag prova lo zip rilasciato senza quel gruppo (`scripts/php --package`) | `internal.rs` |
| Test PHP: un PHP a parte con l'estensione (`RunsPhp::php`), le fixture, un percorso temporaneo che non esiste ancora o una cartella vuota, e un ods costruito nel test (`Workbooks::fixture`, `Workbooks::temporaryPath`, `Workbooks::emptyDirectory`, `Workbooks::ods`), un filtro di scrittura che aggiunge `!` a ogni flush di chiusura (`TailFilter`) e uno stream wrapper che non riesce a fare il flush (`UnflushableStream`) | `tests/RunsPhp.php`, `tests/Workbooks.php`, `tests/TailFilter.php`, `tests/UnflushableStream.php` |

## Fuzzing (`fuzz/`)

| Tema | Dove |
|---|---|
| Allocatore contatore (`crates/cellstream/tests/common/blocks.rs`, incluso con `#[path]`), budget minimo più 4 MiB, lettura di tutto il Workbook toccando ogni Value (`check`) | `src/lib.rs` |
| Un target per lettore; quello csv sceglie le CsvOptions dal primo byte, xlsx, ods e xls aprono col formato dichiarato con `open` di `crates/cellstream/src/fuzz.rs` | `fuzz_targets/csv.rs`, `xlsx.rs`, `ods.rs`, `xls.rs` |
| Il target del solo Compound File, semi xls, e il suo punto d'ingresso nel Core, solo con `cfg(fuzzing)` | `fuzz_targets/cfb.rs`, `crates/cellstream/src/fuzz.rs` |
| I target del parser delle Formule: `formula` (testo, con `parse(emit(ast)) == ast`) e `rgce` (token di xls); i loro punti d'ingresso in `fuzz.rs` arrivano a xls con `fuzz_compile` e `fuzz_decompile` di `xls/formula.rs` | `fuzz_targets/formula.rs`, `rgce.rs`, `crates/cellstream/src/fuzz.rs` |
| I semi di `formula` e `rgce`, estratti dalle fixture e da `corpus/files/` | `scripts/formula_seeds.py` |
| La memoria viva massima entro budget più tolleranza, per ogni target | `fuzz/src/lib.rs`: `within_budget`, e `check` per un Reader |
| Build e corse in WSL (`~/cellstream-fuzz`), semi dalle fixture e da `corpus/files/` per estensione (xlsx anche `xlsm`) | `scripts/fuzz build`, `scripts/fuzz run TARGET [ARG...]` |

## Test (`crates/cellstream/tests/common`)

| Tema | Dove |
|---|---|
| I test di integrazione in un binario solo, che elenca i file (`mod nome;`, e una guardia fallisce se ne manca uno): uno solo si esegue con `cargo test --test all nome::`. `memory.rs` e `budget_ceiling.rs` restano binari propri, perché contano la memoria del processo | `tests/all.rs` |
| La lettura col budget minimo accanto a quella di default (`reads_the_same`, `Facts`), per `budget.rs` e `corpus.rs` | `smallest_budget.rs` |
| Dump testuale di tutto ciò che il Reader dà | `dump.rs` |
| Fixture e file di una cartella | `files.rs` |
| Opzioni di lettura di un file del corpus | `options.rs` |
| Un lavoro per file su tutti i core | `parallel.rs` |
| Round trip e matrice dei formati (`pair`, `check_cross`, `normalize_for`) | `round_trip.rs`; il generatore in `round_trip/generate.rs`, i seriali in `round_trip/serial.rs`, ciò che è di un solo File Format in `round_trip/{xlsx,xls,ods,csv}.rs` |
| Checklist riscritta da cellstream (`report_adding`) | `checklist.rs` |
| Uno stream xls diviso in record (`split_records`: offset, tipo, dati), anche per i test unitari di `src/xls.rs` | `xls_records.rs` |
| LibreOffice come oracolo nei test (`Soffice`) | `soffice.rs`, dichiarato solo in `tests/all.rs` (`crate::soffice`), perché il suo lucchetto sia uno; per le conversioni di `cargo xtask`, `xtask/src/soffice.rs` |
| Le parti di un pacchetto scritto, lette col crate `zip` (`parts`) | `package.rs` |
| Le Cells di una riga da scrivere (`cells`) e il riferimento A1 di una Cell (`a1`) | `cells.rs` |
| Allocatore contatore che tiene il picco della memoria viva (`peak`), anche per `fuzz/src/lib.rs` | `blocks.rs` |

## Scrittori delle checklist (`crates/cellstream/examples/common`)

| Tema | Dove |
|---|---|
| I file delle checklist che Excel desktop risalva come fixture, scritti dagli esempi `*_checklist` e di nuovo dai test `tests/*_checklist.rs` che li confrontano | `xlsx_checklist.rs`, `xls_checklist.rs`, `ods_checklist.rs` |
| Helper condivisi (`Result`, `create`, `labelled`, `style`, i `*_in` con un nome di file): `xls_checklist` e `ods_checklist` riusano quelli di `xlsx_checklist` | `xlsx_checklist.rs` |
| Le Formule delle checklist di xls e xlsx: campioni del compilatore, Cached Result sbagliato, Sheet citati | `formulas.rs` |
| Il file dei record `RK`, `MulRk` e `MulBlank` per la fixture `compact-records-resaved` (esempio `compact_records`), e i suoi Number per il test | `compact_records.rs` |

## Strumenti (`xtask/`, `scripts/`)

| Tema | Dove |
|---|---|
| Comandi di `cargo xtask`, con l'elenco nella doc del modulo | `xtask/src/main.rs` |
| `corpus fetch` (sha256), `corpus pin <owner/repo>`, il manifest | `xtask/src/corpus.rs` |
| `corpus compare`: Values di cellstream contro il csv di LibreOffice | `xtask/src/libreoffice.rs` |
| Apertura in Excel desktop prima di un rilascio: file rifiutati o riparati (`CorruptLoad`), poi `excel compare`, Value e Formule di cellstream contro la copia ricalcolata da Excel | `scripts/excel.ps1`, `xtask/src/excel.rs`; le differenze note in `scripts/excel-known.txt` |
| `libreoffice fixtures`: le fixture xlsx di Excel convertite in ods | `xtask/src/fixtures.rs` |
| `libreoffice written-formulas`: le Formule scritte in ods da cellstream e convertite in xlsx | `xtask/src/written.rs` |
| `stub --check`: lo stub PHP scritto a mano contro quello generato | `xtask/src/stub.rs` |
| Il pacchetto Composer `cellstream/stubs`: `composer.json` e README, invio al suo repo, prova con Composer e PHPStan | `crates/cellstream-php/stubs/`, `scripts/stubs`, `scripts/stubs_test` |
| LibreOffice headless per le conversioni di xtask (`Soffice`, `CELLSTREAM_SOFFICE`) | `xtask/src/soffice.rs`; per i test, `tests/common/soffice.rs` |
| `.specs/` del clone principale, condivisa dai worktree (`specs_dir`) | `scripts/fetch_specs.py`, usata da `generate.py` e `validate_ods.py` |
| Lo stream `Workbook` di un xls e i suoi record (`workbook_stream`, `records`) | `scripts/xls_formula_dump.py`, usati da `formula_seeds.py` |
| La copia dell'albero in WSL con rsync e la corsa lì (`in_wsl`), per `scripts/bench`, `scripts/fuzz` e `scripts/php` | `scripts/wsl.sh` |
| Il grafico dei tempi del README (`assets/benchmark-*.svg`), dalla tabella di `docs/performance.md` | `scripts/readme_chart.py` |
| Se il branch tocca dei percorsi (`changed`), per saltare php, fuzz e bench | `scripts/check` |

## Benchmark (`bench/`)

| Tema | Dove |
|---|---|
| xorshift128+ di §11 su interi PHP con segno | `src/Rng.php` |
| Righe dei dataset di §11 (tipi per colonna, stringhe ripetute, indici di Style) | `src/Rows.php`; gli SHA-256 attesi in `tests/generator_test.php` |
| Le stesse righe in Rust, per i bench `criterion` del Core | `crates/cellstream/benches/common/rows.rs`; il test `crates/cellstream/tests/bench_generator.rs` controlla gli stessi SHA-256 |
| Il Core da solo in `criterion`: scrittura e lettura per formato, il Value del Binding per ogni generato | `crates/cellstream/benches/core.rs`; si lancia con `cargo bench -p cellstream --bench core`, `-- --test` per una corsa sola |
| Catalogo dei dataset per File Format (taglie, varianti, troncamento di xls) | `src/Dataset.php` |
| Una libreria misurata (scrittura, lettura, i suoi 8 Style) e il registro per nome | `src/Library.php`, un adattatore per libreria (`src/CellStreamLibrary.php`), `src/Libraries.php` |
| Runner della memoria: un processo per misura, baseline, JSONL | `memory.php` (il padre), `measure.php` (il figlio); si lancia con `scripts/bench memory` |
| Runner del tempo: riscaldamento + 5 ripetizioni, verifica, spazio temporaneo da `/proc/PID/fd` | `time.php` (il padre), `measure.php ... time` (il figlio); si lancia con `scripts/bench time` |
| Ciò che i due runner condividono: opzioni, misure del catalogo filtrate da `--only`, file delle letture in `data/`, righe JSONL | `runner.php` |
| Rapporto: i JSONL contro le soglie di §11, PASS/FAIL/MISSING, exit 1 se una non passa | `report.php`; si lancia con `scripts/bench report [--only=REGEX] [FILE...]`, dove `--only` sceglie le soglie che decidono; nei workflow l'action `.github/actions/bench` misura e giudica |
| `check`, `digest` e un runner lanciato con le sue righe JSONL (`run_runner`) dei test | `tests/helpers.php` |
