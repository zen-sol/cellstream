## 8. Errori

([Modello degli errori del Core ed eccezioni PHP](https://github.com/zen-sol/cellstream/issues/24))

### 8.1 Il tipo

`cellstream::Error` è una struct opaca con `kind() -> ErrorKind`, `location() -> &Location` e `source()` (la causa: `std::io::Error`, errore di `quick-xml`, ...). Un solo tipo per tutti i File Format. `ErrorKind` è `#[non_exhaustive]` e senza dati. **Errori delle Formule** (decisione dell'utente, [Fase 11, 11.1f](https://github.com/zen-sol/cellstream/issues/827), [#114](https://github.com/zen-sol/cellstream/issues/114)): `ErrorKind` non cambia, e un `InvalidValue` o un `LimitExceeded` che viene dal testo di una Formula porta in `formula() -> Option<&FormulaError>` il motivo (`reason()`) e la posizione in caratteri Unicode, a base 0 dall'`=` come i getter di `Location` (`position()`), dell'operando rifiutato o, per la sintassi, di ciò che non ci si aspettava; un limite dell'intera Formula (lunghezza, peso in xls) non ha posizione. `FormulaErrorReason` è `#[non_exhaustive]`: `Syntax`, `UnavailableFunction` (funzione che il formato non ha o, in una Conversion, sconosciuta, §6), `ArgumentCount`, `UnsupportedReference` (altro Workbook, tabella, nome definito in xls), `MissingSheet` (trovato a `finish`), `Unsupported` (ogni altro elemento che il formato non tiene, come `#` e `@` in xls e ods), `Limit` (ogni `LimitExceeded`). Un errore del Cached Result o dell'intervallo di una Formula matrice non è del testo, e non lo porta. **Password sbagliata** (decisione dell'utente, [Fase 11, 11.8a](https://github.com/zen-sol/cellstream/issues/827), [#32](https://github.com/zen-sol/cellstream/issues/32)): `ErrorKind` non cambia, e un `Encrypted` ha `is_wrong_password()` a `true` se la password era data ed è sbagliata; è `false` se manca o se cellstream non conosce la cifratura, e per ogni altro errore.

| `ErrorKind` | Quando | Effetto |
|---|---|---|
| `Io` | errore del sistema operativo su input, output o cartella temporanea | avvelena |
| `UnsupportedFormat` | contenuto non riconosciuto, o formato fuori perimetro riconosciuto (xlsb, fods, BIFF5 e precedenti) | (in apertura) |
| `Encrypted` | file cifrato: password mancante o sbagliata, o cifratura che cellstream non conosce (§9.5) | (in apertura) |
| `Corrupt` | violazione della specifica che non tolleriamo (§8.4) | avvelena |
| `LimitExceeded` | limite del File Format di destinazione; il messaggio nomina il limite | recuperabile |
| `InvalidValue` | valore che il formato non sa rappresentare | recuperabile |
| `MemoryBudgetExceeded` | struttura che non può riversarsi su disco oltre il budget | avvelena |
| `EditRefused` | modifica che il file ricevuto non permette (§9.6): un file firmato, una Cell coperta da un'unione, una Cell che non è la prima di una matrice, un'intestazione di tabella; il messaggio dice il motivo, la posizione lo Sheet e la Cell (decisione dell'utente, [Fase 12, 12.1c](https://github.com/zen-sol/cellstream/issues/889), 2026-12-28) | (in apertura o in `save`, che chiude l'`Editor`) |
| `Usage` | uso scorretto dell'API, oggetto avvelenato, opzioni non valide o in conflitto in Rust | recuperabile |

### 8.2 Recuperabili e avvelenanti

- **Recuperabili** (`LimitExceeded`, `InvalidValue`, `Usage`): si controllano prima di scrivere qualsiasi byte. La chiamata non ha effetto e l'oggetto resta usabile.
- **Avvelenanti** (`Io`, `Corrupt`, `MemoryBudgetExceeded`): ogni chiamata successiva dà `Usage` con l'errore originale come causa. Un Writer avvelenato si comporta come uno distrutto senza `finish()`. Un `Corrupt` avvelena l'intero Reader (in futuro si potrà limitare allo Sheet). Un panic avvelena solo nel Binding (§7.3); il Core non lo intercetta ([8.17a](https://github.com/zen-sol/cellstream/issues/523), decisione dell'utente).
- **Eccezioni**: `Corrupt` da `properties()` (§5.6) e da `unread_contents()` (§6) non avvelena. Il `LimitExceeded` del Reader csv per un campo non vuoto oltre gli indici dell'API avvelena, perché il csv si legge una volta sola e la riga non si può saltare (§9.0, [#343](https://github.com/zen-sol/cellstream/issues/343)).

### 8.3 Posizione

`Location` ha tutti i campi facoltativi: `sheet` (nome), `row` e `column` (base 0 nel Core; in PHP un getter per base, §8.5), `part` (per esempio `xl/worksheets/sheet2.xml` o lo stream `Workbook`), `offset` (byte nella parte) e `line` (riga fisica del csv, a base 0 come gli altri getter) ([#343](https://github.com/zen-sol/cellstream/issues/343)). Il messaggio è in inglese, nomina la regola o il limite e include la posizione come la vede l'utente: la Cell in notazione A1 (`cell B5`), la riga e la colonna da sole a base 1 (`row 5`, `column B`), la posizione in una Formula a base 1 (`character 4 of the formula`; un errore di sintassi la dice nel suo testo, §5.2). I getter di `Location` restano a base 0. Si riporta ciò che si sa già quando l'errore nasce, e niente di indovinato (decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)): un numero di riga illeggibile non nomina una riga; un errore di una Cell (indice di Style illeggibile in xlsx, record di Cell troncato in xls dopo riga e colonna) nomina la Cell; un record troncato prima della Cell nomina lo Sheet. Nel Binding un `InvalidValue` di `addRow` per un valore che il Core non riceve (una stringa non UTF-8, anche di una Formula, di un `ErrorValue` o di uno Style, un `int` oltre ±2^53, una data o un intervallo che non si converte) nomina lo Sheet e la Cell, o lo Sheet e la riga per lo Style di riga (decisioni dell'utente, [Fase 11, 11.12c](https://github.com/zen-sol/cellstream/issues/827), [#834](https://github.com/zen-sol/cellstream/issues/834)).

### 8.4 Tolleranza

**Regola unica: si tollera ciò che lascia il dato univoco; si dà errore quando bisognerebbe inventare un valore.** Nessuna opzione di tolleranza nella v1, nessun canale di avvisi.

- **Tollerati in silenzio**: conteggi sbagliati, elementi e attributi sconosciuti, prefissi di namespace insoliti, parti facoltative mancanti, indice di Style fuori intervallo (→ default), Formula non traducibile (→ `has_formula` senza `formula`).
- **`Corrupt`**: numero non interpretabile, indice della SST fuori intervallo, riferimento di Cell illeggibile, righe o Cell fuori dall'ordine che il formato impone (non in xls, §9.2), larghezze delle colonne dopo i dati (non in xls, §5.4), ZIP o XML troncati, Cell non vuota oltre la griglia del formato (§9.0), e per il csv byte non valido nell'encoding o virgoletta mai chiusa.

### 8.5 Eccezioni PHP

Interfaccia marcatore `CellStream\Exception extends \Throwable` con `getSheet(): ?string`, `getRow(): ?int`, `getRowIndex(): ?int`, `getColumn(): ?int`, `getColumnIndex(): ?int`, `getPart(): ?string`, `getOffset(): ?int`, `getCsvLine(): ?int` e `getCsvLineIndex(): ?int`. Con la convenzione di §7.2, `getRow()`, `getColumn()` e `getCsvLine()` sono numeri a base 1 come nel messaggio (`row 5`, la colonna A è 1, `line 7`), le varianti `Index` sono a base 0 come i getter di `Location`; `getOffset()` è un byte, da 0. La riga del csv non si chiama `getLine()`, che è di `\Throwable` ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q3). Le classi sono `final`, tranne `InvalidValue` ed `EncryptedWorkbook`.

| `ErrorKind` | Classe | Estende |
|---|---|---|
| Io | `CellStream\IoFailure` | `\RuntimeException` |
| UnsupportedFormat | `CellStream\UnsupportedFormat` | `\RuntimeException` |
| Encrypted | `CellStream\EncryptedWorkbook` | `\RuntimeException` |
| Corrupt | `CellStream\CorruptWorkbook` | `\RuntimeException` |
| LimitExceeded | `CellStream\LimitExceeded` | `\DomainException` |
| InvalidValue | `CellStream\InvalidValue` | `\DomainException` |
| MemoryBudgetExceeded | `CellStream\MemoryBudgetExceeded` | `\RuntimeException` |
| EditRefused | `CellStream\EditRefused` | `\RuntimeException` |
| Usage | `CellStream\InvalidUsage` | `\LogicException` |

- Da PHP si costruiscono con gli argomenti di `\Exception`: `__construct(string $message = '', int $code = 0, ?\Throwable $previous = null)`; un'eccezione costruita da PHP non ha posizione, e ogni getter di posizione dà `null` (decisione dell'utente, [7.5](https://github.com/zen-sol/cellstream/issues/471)).
- Un oggetto avvelenato dà `InvalidUsage` con l'errore originale in `getPrevious()`.
- **`CellStream\InvalidFormula`** (decisione dell'utente, [Fase 11, 11.1f](https://github.com/zen-sol/cellstream/issues/827), [#114](https://github.com/zen-sol/cellstream/issues/114)): è la classe di un `InvalidValue` col dettaglio di §8.1; estende `InvalidValue`, che quindi non è più `final`, così un `catch (InvalidValue)` esistente la prende. Ha `getReason(): ?FormulaErrorReason`, `getPosition(): ?int` (a base 1, l'`=` è 1) e `getPositionIndex(): ?int` (a base 0), `null` se la costruisce PHP. L'enum `CellStream\FormulaErrorReason` ha i casi del Core tranne `Limit`: un limite resta `LimitExceeded`, senza questi getter, con la posizione nel messaggio.
- **`CellStream\WrongPassword`** (decisione dell'utente, [Fase 11, 11.8a](https://github.com/zen-sol/cellstream/issues/827), [#32](https://github.com/zen-sol/cellstream/issues/32)): è la classe di un `Encrypted` con `is_wrong_password()`; estende `EncryptedWorkbook`, che quindi non è più `final`, così un `catch (EncryptedWorkbook)` esistente la prende. Non ha metodi suoi.
- Un panic è `\Error`, fuori dalla gerarchia. Le opzioni non valide sono `\ValueError`.
- **Requisito con un test PHPUnit**: le eccezioni di cellstream hanno `getFile()` e `getLine()` del chiamante PHP e una trace non vuota. `#[php_class]` da solo non ci riesce (ext-php-rs #203): il Binding li riempie da sé (§7.3, Q13).
