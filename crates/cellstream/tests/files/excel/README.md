# Fixture salvate da Excel desktop

File di riferimento **salvati da Excel desktop** (Microsoft 365), usati come input dei test di lettura e come termine di paragone per i writer. Sono file, non codice: nessun sorgente di altre implementazioni è coinvolto ([ADR 0001](../../../../../docs/adr/0001-clean-room-implementation.md)).

Origine: [Raccolta dei file di riferimento da Excel desktop](https://github.com/zen-sol/cellstream/issues/46).

## Come si rigenerano

I file li produce [`make-fixtures.ps1`](make-fixtures.ps1), che pilota Excel via COM: digita in Excel ciò che digiterebbe una persona e salva con **Salva con nome**. Lo script è in PowerShell e non in `xtask` perché, per sua natura, richiede Windows ed Excel.

Lo lancia l'agente, sulla stessa macchina di Excel, senza chiedere prima all'utente, e lo rilancia finché genera senza errori. Lo script controlla da solo le condizioni qui sotto: Excel chiuso, lo schermo al 100% (lo imposta lui e misura una colonna) e, per la checklist, il nome utente `cellstream`. Se una manca, si ferma con un messaggio. Solo allora l'agente chiede all'utente di sistemarla (per esempio disconnettersi e rientrare) e lo rilancia.

Prima di lanciarlo:

1. **Ridimensionamento dello schermo**: Excel misura la Maximum Digit Width ai DPI dello schermo, quindi le larghezze valgono solo al 100% (96 DPI). Lo script porta da solo lo schermo al 100% con un'API non documentata di Windows (`SPI_SETLOGICALDPIOVERRIDE`) e alla fine ripristina il valore originale, anche se fallisce. Prima di generare verifica che in Excel una colonna da 8,43 con Calibri 11 misuri 64 px; se non è così si ferma. In quel caso: Impostazioni > Schermo > Ridimensionamento al 100%, disconnettersi, rientrare e rilanciare.
2. Per `macro.xlsm`: Excel > File > Opzioni > Centro protezione > Impostazioni Centro protezione > Impostazioni macro > **Considera attendibile l'accesso al modello a oggetti dei progetti VBA**. Senza, lo script salta solo quel file. A fine generazione l'opzione va tolta.
3. Excel chiuso.

```powershell
powershell -ExecutionPolicy Bypass -File crates\cellstream\tests\files\excel\make-fixtures.ps1
# oppure solo alcune fixture:
powershell -ExecutionPolicy Bypass -File crates\cellstream\tests\files\excel\make-fixtures.ps1 -Only values,styles
```

Lo script scrive `generation-log.json`: build e lingua di Excel, separatori, DPI e la tabella delle larghezze misurate. Gira in strict mode, e una fixture che fallisce non ferma le altre: il suo errore, con la riga, va a schermo e nel campo `failed` del log, e alla fine lo script esce con 1 ([#311](https://github.com/zen-sol/cellstream/issues/311)). Il log si committa con i file. Rigenerare cambia i byte (Excel registra date e versioni): si rigenera solo quando serve una fixture nuova, mai per abitudine.

## Le fixture

Ogni cartella di lavoro si costruisce in xlsx e poi si salva negli altri formati. "Salvato da Excel" vale anche per ods e csv: sono il dialetto che produce Excel, diverso da quello di LibreOffice.

| Fixture | Formati | Cosa contiene | A cosa serve |
|---|---|---|---|
| `values` | xlsx, xls, ods, csv (`-local`: separatore di elenco di Windows, ANSI; `-utf8`: CSV UTF-8) | String (non ASCII, emoji, a capo, spazi ai bordi, 32.767 caratteri, `'00123`, numero in formato testo), Number (0,1, 1E308, subnormale, 2^53+1), Bool, i 7 Error Value, Date, DateTime, ora, durata `[h]:mm:ss` oltre 24 ore, Cell vuota con Style, Rich Text | Modello dei valori, Type Inference, dialetto csv di Excel |
| `dates-1900`, `dates-1904` | xlsx, xls | Le stesse date nei due Date System, come Formula e come costante; seriale 60 (il 29/02/1900 fantasma); data precedente al 1900 come testo | Date System |
| `formulas` | xlsx, xls, ods | Formule semplici e tra Sheet, una digitata in italiano (`SOMMA`), `_xlfn.` (`CONCAT`, `XLOOKUP`, che in xls diventano `#NAME?`), percentuale, intersezione, unione, condivise (`D1:D5`), matrice CSE (`E1:E5`), matrice dinamica (`SEQUENCE`), risultati String/Bool/Error | Canonical Formula Syntax, formule condivise e matrici, Cached Result |
| `formula-probes` | xls | Una prova per riga: identificativo, testo e Formula. Classi delle Ptg (riferimenti in parametri `val`, `ref` e `ref / val`, matrici, INDEX/OFFSET/INDIRECT), `PtgAttr` di IF, CHOOSE e SUM, token Mem (intersezione, unione, `:` con INDEX), funzioni volatili, operatori, costanti (intere, decimali, matrici, argomenti mancanti), spazi, riferimenti tra Sheet e 3D, risultati String da 32.767 e 20.000 caratteri, annidamento 8 e 9, 30 e 31 argomenti. Seconda serie (righe 62–101): classi nei casi annidati, le 23 funzioni "val che accetta un intervallo", intervalli al contrario, `#REF!`, TODAY/CELL/INFO. Terza serie (righe 102–116): funzioni che restituiscono una matrice, funzioni in contesto array, `#REF!` in ogni posizione. Quarta serie (righe 117–125): indice di CHOOSE in contesto array, classe dei token Mem, token Mem annidati | Compilatore xls della Fase 3 ([#106](https://github.com/zen-sol/cellstream/issues/106), [#102](https://github.com/zen-sol/cellstream/issues/102) Q36–Q40, Q44–Q46): ciò che [MS-XLS] non decide |
| `styles` | xlsx, xls, ods | Tutto il nucleo comune: font, tinta unita (RGB, tema con tinta, indicizzato), un pattern fuori perimetro, i 13 stili di bordo più nessuno (nell'xlsx ne restano 12: `slantDashDot` manca), bordi diversi per lato, 8 + 5 allineamenti, a capo, riduci per adattare, rotazioni, protezione, Number Format predefiniti e personalizzati (€, data italiana `[$-410]`, sezioni, frazione, tempo trascorso) | Perimetro degli Style e traduzione dei Number Format |
| `merged` | xlsx, xls, ods | Unioni orizzontali, verticali, rettangolari e una molto grande (`A10:Z2000`) | Celle unite |
| `column-widths-calibri11` | xlsx, ods | Font Normal Calibri 11 (il nostro per xlsx); larghezze 0, 0,5, 1, 2, 8,43, 10, 15,5, 50, 100, 255 | Formula di ECMA §18.3.1.13, regola `MOD 8` |
| `column-widths-arial10` | xls, xlsx | Stesse larghezze con Arial 10 (il nostro per xls) | Padding di `coldx` |
| `column-widths-aptosnarrow11` | xlsx | Stesse larghezze con Aptos Narrow 11, il default di Microsoft 365 | MDW di Aptos |
| `properties` | xlsx, xls, ods | Titolo, oggetto, parole chiave, descrizione con è, €, 日本語, emoji e a capo; le date le imposta Excel. Autore e autore dell'ultima modifica restano vuoti: lo script attiva "rimuovi informazioni personali" per non pubblicare il nome dell'account Office | Document Properties, CodePage che usa Excel in xls |
| `custom-properties` | xlsx, xls, ods | Una proprietà personalizzata per tipo di Excel: testo, intero, decimale, sì/no, data, testo vuoto e di 300 caratteri. Nel log `generation-log-custom-properties.json` anche ciò che Excel legge delle forme di `scripts/custom_property_probes.py`, un file ciascuna, e dei file di cellstream (esempio `custom_properties`); l'XML di quelle forme è in `custom-property-forms.json`, che i test di lettura rileggono | Proprietà personalizzate ([#47](https://github.com/zen-sol/cellstream/issues/47), vedi sotto) |
| `office-properties` | xlsx, xls, ods | Categoria, responsabile, azienda e stato, con è, 日本語, emoji, `&`, `<` e a capo. L'autore è `cellstream`: con "rimuovi informazioni personali" Excel salva vuoti responsabile e azienda, quindi lo script lo disattiva, controlla il nome utente e salva da una cartella senza il nome dell'utente | Proprietà di Office ([#48](https://github.com/zen-sol/cellstream/issues/48), vedi sotto) |
| `strict` (e `strict-transitional`) | xlsx | Lo stesso Workbook salvato come xlsx Strict (formato 61) e Transitional: String, Rich Text, Number, Bool, `#DIV/0!`, `#SPILL!`, una matrice dinamica, bordi, colore del tema, celle unite, larghezze, un foglio nascosto, un grafico, le Document Properties, anche di Office e personalizzate; log in `generation-log-strict.json` | Lo Strict si legge come la copia Transitional (`tests/strict.rs`) |
| `strict-dates` (e `strict-dates-transitional`) | xlsx | Gli stessi seriali con formati di data, data e ora, ora e tempo trascorso, salvati come Strict e Transitional; nel foglio `early` quelli prima del 1° marzo 1900, che Excel mostra diversi nei due | Date `t="d"` e base delle date dello Strict (`tests/strict.rs`) |
| `strict-without-conformance` e `transitional-with-conformance` (con le `-resaved`) | xlsx | `strict-dates` senza `conformance="strict"` e la copia Transitional con l'attributo, cambiate dallo script; `generation-log-strict-conformance.json` ha il seriale e il testo che Excel mostra nel foglio `early` | La base delle date segue l'attributo e non il namespace: senza, un `t="d"` prima del 1900 è `#VALUE!` e il 1900-02-28 è il seriale 59; con, il seriale 0 è il 1899-12-30 (`tests/strict.rs`, §5.1) |
| `unread-contents` | xlsx, xls, ods | Ciò che cellstream non legge, ogni tipo un numero noto di volte: 4 immagini (due uguali, una in un gruppo, lo sfondo di un foglio), 3 grafici (uno è un foglio), 3 commenti, 2 tabelle pivot, 3 convalide (una con l'elenco in un altro foglio, che Excel non salva in xls), 5 regole di formattazione condizionale, 1 tabella, 3 nomi definiti. In più ciò che non si conta: una forma, un pulsante, l'immagine di un'intestazione, un filtro, area e titoli di stampa, un nome nascosto. In ods Excel non salva scala di colori, barra dei dati e icone, e mette lo sfondo nella pagina | `unread_contents()` ([#835](https://github.com/zen-sol/cellstream/issues/835), `tests/unread_contents.rs`) |
| `unread-contents-modern` | xlsx | Un'immagine, un grafico di Excel 2016 (`chartex`, dentro un `mc:AlternateContent`), una barra dei dati (`<cfRule>` con la sua estensione `x14`) e una regola che cita un altro foglio (solo `x14`) | Come `unread-contents` |
| `sheets` | xlsx, xls, ods | Sheet con spazi e non ASCII nel nome, vuoto, nascosto, molto nascosto; Cell agli angoli (`XFD1048576` in xlsx, `IV65536` in xls). L'ods è l'xlsx risalvato (blocco `sheet-visibility`): il molto nascosto è nascosto | Elenco e selezione degli Sheet, limiti |
| `sheet-visibility/` | xlsx, xls, ods | `base.*`, tre Sheet col primo visibile, e `hidden.*`, lo stesso file con anche il primo nascosto nei byte (Excel non lo salva). In `generation-log-sheet-visibility.json` il `Visible` di ogni Sheet: l'xlsx senza Sheet visibili non si apre, l'xls si apre senza schede, l'ods mostra il primo | Visibilità ([#473](https://github.com/zen-sol/cellstream/issues/473), [#827](https://github.com/zen-sol/cellstream/issues/827) 11.7a, spec §9.0; `tests/sheet_visibility.rs`) |
| `protection-encrypted` | xlsx, xls | Password di apertura `cellstream` | L'xls si legge con la password (RC4 CryptoAPI a 128 bit, spec §9.5); senza, un errore chiaro. Così l'xlsx (Agile, AES-256 e SHA-512) |
| `protection-encrypted-255` | xlsx | Password di 254 `a` e una `b`, la più lunga che Excel accetta. Le altre prove di `-Only password-limits` stanno solo in `generation-log-password-limits.json`: con la password vuota Excel salva in chiaro, e un file in chiaro si apre con qualsiasi password; con 256 caratteri o 128 emoji (256 unità UTF-16) non salva, con 127 emoji sì; una password con l'ultimo carattere diverso non apre il file | Limiti della password ([#32](https://github.com/zen-sol/cellstream/issues/32), [#827](https://github.com/zen-sol/cellstream/issues/827) 11.8a, spec §9.5) |
| `protection-encrypted-written-resaved` | xlsx | L'xlsx cifrato di cellstream (`../libreoffice/written-encrypted/written.xlsx`, password `pàss€1`) aperto e risalvato da Excel, cifrato con la stessa password; `-Only encrypted`, log in `generation-log-encrypted.json` | Excel apre ciò che cifriamo ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R30) |
| `velvet-sweatshop` | xlsx, xls | Salvati da Excel con la password `VelvetSweatshop`: Excel li apre senza chiederla, anche se gliene si dà un'altra | Si aprono senza password (spec §9.5) |
| (`encrypted-ods`) | — | Solo il log `generation-log-encrypted-ods.json`: Excel non apre i tre ods cifrati di `../libreoffice/encrypted/`, nemmeno con la password | Spec §9.5 |
| `protection-encrypted-xor`, `-rc4` | xls | XOR e RC4 a 40 bit, password `pàss€1`; `-Only ciphers`, log in `generation-log-ciphers.json`, che ha anche l'esito di `../libreoffice/encrypted/standard.xlsx`. Excel 16 non ha un'opzione che li chieda (`SetPasswordEncryptionOptions` rifiuta `OfficeXor` e `OfficeStandard`) e `SaveAs` li cambia in CryptoAPI, ma `Save` li tiene: lo script salva sul posto un xls in chiaro di Excel offuscato da `scripts/xor_xls.py` e `../libreoffice/encrypted/rc4.xls` | Excel li salva e li apre con la password, li rifiuta con un'altra ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R31) |
| `protection-sheet` | xlsx, xls | Sheet protetto (password `cellstream`), file non cifrato | Si legge normalmente |
| `macro` | xlsm | Una macro banale in un modulo | Il lettore ignora `vbaProject.bin` |
| `rich-errors` | xlsx | Etichetta in A, caso in B: `#SPILL!` (`=SEQUENCE(1,2)` bloccata da C2) e `#CALC!` (`=FILTER` vuota) come Cached Result e, incollati come valori, come valori; `=@D2:D4`, `=@INDEX(D2:D4,0)`, `=SUM(F2#)` con `F2` che si espande; `=SUM(D2,` a capo `D3)`; con l'etichetta in G, `@` in Formule che si espandono: `=D2:D4+@F2:F4` (H2) e `=SEQUENCE(@D2:D4)` (J3) | Rich Value degli errori nuovi (`<v>` di ripiego, parti `richData`), forma di `#` e `@` in `<f>`, LF in `<f>` (spec §5.2, §9.1; [Fase 4, 4.22](https://github.com/zen-sol/cellstream/issues/178)). Il testo mostrato e `Formula2` di ogni Cell sono nelle note del log |
| `theme-colors` | xlsx, xls, ods | Righe 2–13: i 12 `XlThemeColor` (1 dark1 … 12 followed hyperlink); tinte 0, −0,5, −0,25, −0,1, 0,25, 0,4, 0,6, 0,8 come riempimento (B–I) e come colore del font (K–R) | L'ods dà l'RGB che Excel risolve, l'xlsx l'indice di tema e la tinta: HLSMAX 240 (§5.3, 4.8), ordine dell'indice di tema e `sysClr` → `lastClr` (4.14) |
| `sst-rich-continue` | xls | A1:A300: stringhe ricche uniche di 120 caratteri (`r0001 abcdefghij…`), grassetto ogni altra coppia di caratteri (circa 60 format run); B1:B200: `東京1`… con la guida fonetica `トウキョウ` sui primi due caratteri | Se un `Continue` della SST che cade in `rgRun` o in `ExtRst` riparte con il byte `fHighByte` ([MS-XLS] 2.5.293 contro la documentazione di OpenOffice.org; [Fase 4, 4.26c](https://github.com/zen-sol/cellstream/issues/178)) |
| `formula-names` | xls | Una prova per riga del foglio `names`, come `formula-probes`. Nomi del Workbook (riferimento, intervallo, costante, nome di un nome, con punto, non ASCII, con `\`, nascosto, verso un foglio cancellato), nomi di Sheet (stesso nome su due Sheet), `Print_Area`, `Print_Titles`, `_FilterDatabase`, un nome non definito, intersezione fra un nome e uno Sheet; funzioni nuove (`IFERROR`, `CONCAT`, `XLOOKUP`), dell'Analysis ToolPak (`EDATE`, `NETWORKDAYS`) e sconosciute; riferimenti a un altro Workbook (cella, area, nome), a un foglio cancellato (cella, area, 3D); spazi e a capo | Come Excel scrive `Lbl`, `PtgName`, `ExternName` e `PtgNameX` in xls ([Fase 4, 4.31f–g](https://github.com/zen-sol/cellstream/issues/178)); spazi ([#233](https://github.com/zen-sol/cellstream/issues/233)) |
| `shared-formulas` | xls (`-resaved`: lo stesso file riaperto e risalvato) | Una prova per blocco E:F di tre righe del foglio `shared`, riempito con Ctrl+R e Ctrl+D: in C l'identificativo, in D il testo della Formula in alto a sinistra. Riferimenti relativi verso l'alto e la sinistra e verso il basso e la destra, misti, aree, colonne e righe intere, solo assoluti, senza riferimenti, altri Sheet e 3D, nomi, risultato String, unione, intersezione, costante matrice, token Mem, bordi della griglia (`A65535`, `IV1`), un blocco con un buco, uno con una Cell sovrascritta, uno scritto con `Range.Formula`, una coppia | Quando e come Excel scrive `ShrFmla`, `PtgExp`, `PtgRefN` e `PtgAreaN` ([Fase 4, 4.33](https://github.com/zen-sol/cellstream/issues/178)) |
| `array-formulas` | xls, xlsx | Foglio `arrays`: dati in A1:B10, celle di input H1 e H2. Tabelle dati a una variabile per colonna (F2:G6), per riga (F9:J10) e a due variabili (F13:I16); formule matrice CSE su più colonne (`K1:L3`), 1×1 con SUM (`K5`), con risultati String (`K7:K8`), verso un altro Sheet (`K10:K11`), `TRANSPOSE` (`K16:K18`), dinamica `=SEQUENCE(2,2)` (`K13`) | Come Excel scrive `Table`, `PtgTbl`, `Array` e `PtgExp` in xls e `t="dataTable"`/`t="array"` in xlsx ([Fase 4, 4.34](https://github.com/zen-sol/cellstream/issues/178)) |
| `csv-probes` | csv in `csv-probes/` (scritti dallo script), xlsx | 39 csv piccoli aperti da Excel con File > Apri, `en` (`Local` falso, chiamata con il locale en-US: `,` e `.`; `guard-en` ferma lo script se Excel non divide sulla virgola) o `it` (`Local` vero: separatori di Windows, come col doppio clic); ogni foglio aperto è copiato in `csv-probes.xlsx` col nome del csv. Tolleranze (testo dopo la virgoletta di chiusura, virgolette in mezzo, virgoletta mai chiusa, CR da solo, a capo misti e fra virgolette, backslash, record vuoti, spazi), Type Inference (`types`, un campo per riga: le forme di §9.4 e i casi vicini; `types-it` con le forme italiane), riga `sep=` (BOM, maiuscole, spazi, fine riga, tab, due caratteri, virgolette, seconda riga), `ID` (SYLK) | Oracolo del lettore csv ([Fase 5, 5.2](https://github.com/zen-sol/cellstream/issues/321)): `csvProbes` nel log dà per ogni Cell il tipo e il `Value2` di COM, il Number Format e il testo mostrato |
| `function-names` | xlsx, ods | Una chiamata per riga del foglio `functions` per ogni funzione della `function-list` e della tabella delle future function di [MS-XLSX], lette da `src/formula/functions.rs`: in A il nome, in B il testo, in C la Formula. Lo script prova 0, 1, 2, … argomenti (costanti, poi intervalli, poi stringhe) finché Excel accetta; `LET` e `LAMBDA` hanno una chiamata fissa; le funzioni che vanno in rete, nel cloud o nel sistema stanno in `IF(FALSE,…)`, che Excel non valuta. `functionNames` nel log: la Formula accettata, `Formula2` riletta e le funzioni rifiutate. Con Excel 16.0 (2026-11-29) 522 chiamate; rifiutate 111, cioè le funzioni dei fogli macro più `CALL`, `REGISTER.ID`, `PY`, `PQSOURCE` e `SERIES`. Nell'ods 99 nomi `COM.MICROSOFT.*` e 8 `LEGACY.*` | La tabella dei nomi di funzione Excel ↔ OpenFormula (`COM.MICROSOFT.*`, `LEGACY.*`), che nessuna fonte pubblica dà (spec §9.3, [Fase 6](https://github.com/zen-sol/cellstream/issues/348) Q21) |
| `argument-counts` (solo con `-Only`) | txt | Per ogni funzione della tabella del numero di argomenti (spec §5.2) e per i numeri ai suoi confini, un xlsx salvato da Excel con la Formula sostituita (`D1` per ogni argomento): `yes` se Excel lo apre e tiene la Formula, `no` se no. Ogni riga è `NOME TESTO NUMERO ESITO`; lo script riscrive l'esito. In più `PIPPO(D1,D1)`, che si apre, e con 0, 1 e 3 argomenti i 113 nomi che Excel non lascia digitare: 4 si aprono (`GET.FIELD`, `GET.ITEM`, `GET.VIEW`, `SPREADBASE.DATA.FIELD`), 109 (`EVALUATE`, `CALL`…) no, e cellstream li rifiuta in xlsx e in ods (spec §5.2) | La tabella di `formula/functions.rs` ([#113](https://github.com/zen-sol/cellstream/issues/113)) |
| `argument-counts-ods` (solo con `-Only`) | txt | Come `argument-counts`, con un ods salvato da Excel: `NOME` in OpenFormula al posto del nome xlsx. In più i confini di ciò che in ods Excel tiene e in xlsx no, e i 113 nomi che Excel non lascia digitare, con gli stessi esiti che in xlsx | `ODS_ARGUMENTS` di `formula.rs` ([#113](https://github.com/zen-sol/cellstream/issues/113)) |
| `number-formats` | xlsx, ods | Un Number Format per riga del foglio `formats`: in A l'identificativo, in B il formato, in C–F 1234,5678, −1234,5678, 0 e `abc` con quel formato (le quattro sezioni). Il sottoinsieme tradotto, le approssimazioni di `?`, `_x` e `*x`, lingue e valute `[$-LCID]`, e formati fuori dal sottoinsieme (`out-…`, [#350](https://github.com/zen-sol/cellstream/issues/350)). `numberFormats` nel log: il formato che Excel rilegge per ogni riga | Oracolo del traduttore Number Format ↔ data style (spec §5.3, [Fase 6](https://github.com/zen-sol/cellstream/issues/348) Q25–Q27) |
| `ods-formulas` | xlsx, ods | Una prova per riga del foglio `probes`, come `formula-probes`, sulla sintassi di OpenFormula: riferimenti locali, assoluti, ad altri Sheet (con spazio e con apostrofo nel nome), 3D, colonne e righe intere, `XFD1048576`, nomi del Workbook e di Sheet, unione, intersezione, `:` con INDEX, matrici costanti, stringhe, Bool, Error Value e `#REF!`, operatori, argomenti mancanti, spazi, a capo, funzioni nuove e rinominate, `LET`, `LAMBDA` chiamata; in E1:G1 una matrice dinamica, `SUM(E1#)` e `@A1:A3` | Oracolo del parser OpenFormula ([Fase 6, 6.6](https://github.com/zen-sol/cellstream/issues/357)), con `ods-reopened` |
| `ods-reopened` | xlsx (`function-names-reopened`, `formulas-reopened`, `ods-formulas-reopened`) | Gli ods di `function-names`, `formulas` e `ods-formulas` aperti da Excel e risalvati in xlsx (informazioni personali rimosse) | Come Excel rilegge l'OpenFormula che ha scritto: l'oracolo del parser OpenFormula e la scelta fra due nomi Excel per lo stesso nome OpenFormula (decisione dell'utente, 6.6) |
| `excel-01-…` a `excel-11-…` | xls | I file della checklist della Fase 1 scritti da cellstream e risalvati da Excel 16.0.20527 (utente `cellstream`, informazioni personali rimosse) | Rilettura dal lettore xls della Fase 4: confronto con quanto scritto |
| `excel-12-…` a `excel-14-…` | xls | I file della checklist della Fase 3 (Formule) scritti da cellstream, con il BOF alla versione 7, e risalvati da Excel 16.0.20527 (utente `cellstream`, informazioni personali rimosse) | Rilettura delle Formule dal lettore xls della Fase 4: confronto con quanto scritto, e Ptg ricompilate da Excel |
| `excel-01-…` a `excel-10-…` | xlsx | I file della checklist della Fase 2 scritti da cellstream e risalvati da Excel 16.0.20527 (utente `cellstream`, informazioni personali rimosse, salvati da `C:\cellstream-fixtures\`); esclusi `08-…-128` (Excel lo ripara) e `10-…-x000D` (uguale all'altro `10`) | Rilettura dal lettore xlsx della Fase 4: confronto con quanto scritto |
| `excel-rgdb-overflow.xls` | xls | Tre righe; nella prima `=REPT("€",32767)` con il Cached Result, 65.613 byte di Cell: scritto da cellstream (con `rgdb` saturato a 0xFFFF, che Excel apre senza riparazione) e risalvato da Excel 16.0.20527 (informazioni personali rimosse) | `rgdb` del `DBCell` oltre 65.535 ([#165](https://github.com/zen-sol/cellstream/issues/165)): Excel scrive 0 |
| `excel-11-…` a `excel-16-…` | xlsx | I file della checklist della Fase 3 (Formule) scritti da cellstream e risalvati da Excel 16.0.20527 (utente `cellstream`, informazioni personali rimosse, salvati da `C:\cellstream-fixtures\`), comprese le copie da 65 livelli e con la costante da 256 caratteri, che Excel apre; esclusi 8.193 caratteri, 256 argomenti e `_xlpm.`, che Excel ripara | Rilettura delle Formule dal lettore xlsx della Fase 4: `_xlpm.`, `_xlfn._LONGTEXT`, `calcChain.xml` |
| `excel-01-…` a `excel-11-…` | ods | I sei file della checklist della Fase 6 (`01`, `02`, `03`, `05`, `06`, `11`) scritti da cellstream, aperti e risalvati da Excel 16.0.20625 con `make-fixtures.ps1 -Only ods-checklist` (utente `cellstream`, informazioni personali rimosse tranne in `01`, salvati da `C:\cellstream-fixtures\checklist-ods`); log in `generation-log-ods-checklist.json` | Rilettura dal lettore ods: confronto con quanto scritto (6.24d) |
| `xlpm-probes-…` | xlsx | Le prove di [#575](https://github.com/zen-sol/cellstream/issues/575) 575.1, con `make-fixtures.ps1 -Only xlpm-probes` (Excel 16.0.20625): `xlpm-names` costruito in Excel; `dynamic-forms` scritto dallo script con le parti che scrive cellstream e `excel-dynamic-forms` la copia risalvata da Excel; log in `generation-log-xlpm-probes.json` | Nomi `xlpm.`, `@`, `#` e `_LONGTEXT` nel testo canonico (vedi sotto) |
| `sheet-kinds` | xlsx, xlsm, xls | Le schede `work1` (foglio di lavoro, A1:A3 = 1, 2, 3), `chart` (chartsheet su `work1!A1:A3`), `dialog` (dialog sheet), `macro4` (macro sheet di Excel 4, A1 = `macro sheet`), `work2` (foglio di lavoro); l'xls ha anche un modulo VB `Module1`, l'xlsm lo stesso Workbook dell'xlsx salvato con le macro | Ordine delle schede e `SheetKind` ([#738](https://github.com/zen-sol/cellstream/issues/738) 9.1, 9.2; spec §6) |
| `whole-grid` | xls | Foglio `data` (B2 = 5) e foglio `probes` con una prova per riga in A: `=A:IV`, `=1:65536` e le varianti coi `$`, locali, verso `data` e dentro ROWS e SUM, più `data!A:A`, `data!1:1` e `data!A1:IV65536`; digitate nel file riaperto da xls (griglia 256 × 65.536); il dump è [`whole-grid-dump.txt`](whole-grid-dump.txt) | Ciò che Excel scrive e mostra per un'area che copre righe e colonne intere ([#265](https://github.com/zen-sol/cellstream/issues/265), [#738](https://github.com/zen-sol/cellstream/issues/738) 9.5) |
| `reference-operators` | xlsx, ods, xls | Foglio `operators`: K1:K3 = 1, 10, 100; in A1:A4 un'unione e un'intersezione dentro SUM, con e senza parentesi; in A5 `={TRUE,0}`; log in `generation-log-reference-operators.json` | Precedenza fra unione e intersezione ([#366](https://github.com/zen-sol/cellstream/issues/366)) e Bool in una costante matrice ([#615](https://github.com/zen-sol/cellstream/issues/615)) |
| `sheet-names` | xlsx | Foglio `names`, una prova per riga: in A e B due nomi di Sheet, in C se per Excel sono lo stesso nome (rifiuta il secondo in un Workbook che ha il primo); i nomi accettati restano come Sheet del file | Confronto dei nomi degli Sheet senza maiuscole ([#601](https://github.com/zen-sol/cellstream/issues/601), [#792](https://github.com/zen-sol/cellstream/issues/792) 10.4b) |
| `empty-string` | xlsx, ods, xls | Foglio `empty`: in A1 una stringa vuota (il valore di `=""`, incollato), A2 vuota, in B1 e B2 `ISBLANK` di A1 e A2; log in `generation-log-empty-string.json` | Perché una String vuota si scrive come Cell Empty ([#74](https://github.com/zen-sol/cellstream/issues/74), [#792](https://github.com/zen-sol/cellstream/issues/792) 10.4d) |
| `empty-sst-bof7`, `empty-sst-bof0` | xls | Non salvati da Excel e non rifatti dallo script: un xls di cellstream con in A1 un `LabelSst` verso una voce vuota della SST, `ISBLANK(A1)` in B1 e `x` in C1; in `empty-sst-bof0` i campi di versione dei due `BOF` sono a 0. Lo script li apre, log in `generation-log-empty-string.json` | La riparazione della Fase 1 ([#64](https://github.com/zen-sol/cellstream/issues/64)) |
| `external-links` | xlsx; xlsx, xls, ods | `external-links.xlsx` e `external-links-cache.xlsx`, scritti dallo script: tre Formule verso un Workbook che non esiste, con la sua parte `externalLink`, senza e con la cache dei suoi valori; `external-links-resaved.{xlsx,xls,ods}`, il primo risalvato da Excel; log in `generation-log-external-links.json` | Riferimenti ad altri Workbook ([#174](https://github.com/zen-sol/cellstream/issues/174)) |
| `active-sheet/` | xlsx, xls | Non salvati da Excel e non rifatti dallo script (copie di `sheet-kinds` e xlsx di tre Sheet coi `workbookView` cambiati): Sheet attivo nascosto, assente, fuori intervallo o illeggibile, due `workbookView`, `tabSelected` diverso, un grafico attivo, `itabCur` fuori intervallo, primo Sheet nascosto senza `activeTab`. Lo script li apre; in `generation-log-active-sheet.json` lo Sheet che Excel mostra, o il rifiuto | Sheet attivo in lettura ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.12a, 11.11 R24; `tests/active_sheet.rs`) |
| (`corpus-probes`) | — | Solo con `-Only corpus-probes`, con il corpus scaricato: Excel apre `encryptSHA512.xlsx` e `53984.xls`; log in `generation-log-corpus-probes.json` | [#792](https://github.com/zen-sol/cellstream/issues/792) 10.3c, 10.3d |
| `repeated-cells` | xls, xlsx | Foglio `repeated`: un xls salvato da Excel in cui lo script cambia riga o colonna di alcuni record di Cell, per avere Cell ripetute (vuote, con un contenuto, Formule, `MulRk`, `MulBlank`) e due righe scambiate; l'xlsx è ciò che Excel ne risalva; log in `generation-log-repeated-cells.json` | Quale Cell resta fra due nello stesso posto ([#273](https://github.com/zen-sol/cellstream/issues/273)) |
| `formula-spaces` | xls | Una prova per riga del foglio `probes`, come `formula-probes`: spazi e a capo in ogni posizione di una Formula (inizio e fine, operatori binari e unari, parentesi, chiamate, argomenti mancanti, `:`, intersezione, unione, matrici costanti, Formule volatili, funzioni nuove, dell'Analysis ToolPak e sconosciute), misti e fino a 600 di fila; nel foglio `special` una formula matrice e una riempita in giù, e il nome `Rate` con gli spazi; il dump è [`formula-spaces-dump.txt`](formula-spaces-dump.txt) | Come Excel scrive e mostra `PtgAttrSpace` ([#99](https://github.com/zen-sol/cellstream/issues/99), [#233](https://github.com/zen-sol/cellstream/issues/233)) |
| `ods-probes` | xlsx, ods | Un ods scritto a mano da `scripts/ods_probes.py`, una forma per riga (A l'etichetta, B la Cell), aperto da Excel e risalvato: in `probes` date, durate, bordi (solo a sinistra) ed Error Value, in `columns` le colonne nascoste; Excel aggiunge `typed`, con le durate e gli `#N/A` digitati in Excel. LibreOffice apre lo stesso ods: vedi [`written/`](../libreoffice/README.md). Log in `generation-log-ods-probes.json` | Forme che il Writer ods scrive o scriverà ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.2; vedi sotto) |
| `indent`, `indent-limits`, `indent-ods` | xlsx, xls, ods; xlsx, ods; xlsx, ods | Rientri e bordi diagonali, una forma per riga con l'etichetta in A, scritti a mano da `scripts/indent_probes.py`, aperti da Excel e risalvati; `indent-ods.ods` è quello scritto a mano, il suo xlsx ciò che Excel ne legge | Rientro e diagonali ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3b, [#40](https://github.com/zen-sol/cellstream/issues/40)) |
| `frozen-panes`, `frozen-panes/` | xlsx, xls, ods; xlsx, xls | Fogli `both`, `row`, `column`, `scrolled` (bloccato dopo aver scorso alla riga 5) e `split` (diviso), bloccati dalla finestra di Excel; in `frozen-panes/` le forme che Excel non scrive, da `scripts/frozen_panes_probes.py` (xlsx scritti a mano, copie di `frozen-panes.xls` coi record `Pane` e `Window2` cambiati). Lo script le apre; in `generation-log-frozen-panes.json` il `<pane>` che Excel ne risalva, o il rifiuto | Riquadri bloccati ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.12b, 11.11 R25; `tests/frozen_panes.rs`) |
| `page-orientation` | xlsx, xls, ods | Fogli `none` (orientamento mai impostato), `portrait` e `landscape`; log in `generation-log-page-orientation.json`. I test sono in `tests/page_orientation.rs` | Orientamento di stampa ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.12d) |
| `number-format-verdicts` | txt | Cosa fa Excel con ogni Number Format dell'esempio `number_format_verdicts`, un formato per file: formato, esito in xlsx, in xls (`opens`, `drops` se apre come General, `refused`), testo mostrato dall'xlsx; log in `generation-log-number-format-verdicts.json`. I test sono in `tests/number_formats.rs` e in `for_writing_accepts_dbnum1_to_dbnum4` | Validazione dei Number Format ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3a, 11.2c) |
| `default-width`, `default-width-written`, `default-width-xls`, `default-width-ods` | xlsx, xls, ods; xlsx; xls, xlsx; ods, xlsx | Larghezza di default dello Sheet, una forma per foglio, scritte a mano da `scripts/default_width_probes.py`; `default-width-written.xlsx`, `default-width-xls.xls` e `default-width-ods.ods` sono quelle scritte a mano, le altre ciò che Excel ne legge e risalva; log in `generation-log-default-width.json` | Larghezza di default ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3d, [#175](https://github.com/zen-sol/cellstream/issues/175)) |
| `column-elements`, `column-elements-standard` | xlsx | Una forma di `<cols>` per foglio, scritte a mano da `scripts/column_element_probes.py`, e lo stesso file salvato da Excel dopo aver messo a 30 la larghezza di default di ogni foglio (`StandardWidth`); in `generation-log-column-elements.json` i pixel delle colonne A–H prima e dopo, e le forme che Excel apre o rifiuta. I test sono in `tests/editor_widths.rs` | Larghezze nell'`Editor` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8b) |
| `merge-values`, `merge-values-excel` | xlsx | Fogli `by hand` (D1 e D2 con un valore, e la loro somma), `kept` (lo stesso con `D1:D2` unita nel file) e `unmerge`, scritti a mano da `scripts/merge_probes.py`, e lo stesso file salvato da Excel dopo aver unito `D1:D2` del primo e sciolto `B2:C2` dell'ultimo; in `generation-log-merge-values.json` ciò che Excel mostra, e le forme di `<mergeCells>` che apre o rifiuta. I test sono in `tests/editor_merges.rs` | Celle unite nell'`Editor` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8c) |
| `rename-sheets`, `rename-sheets-excel` | xlsx | Fogli `data`, `use`, `end`, `pivots` e il foglio grafico `graph`, che si citano in ogni modo che Excel lascia costruire da COM: Formule (condivise, matrice, 3D), nomi, convalide, formattazioni condizionali, sparkline, tabella, grafici, pivot, forme, controllo modulo, immagine collegata, link; e lo stesso file dopo aver rinominato in Excel `data` in `Dati 2027`, `end` in `Fine`, `pivots` in `it's` e `graph` in `Graph 1`; log in `generation-log-rename-sheets.json`. I test sono in `tests/editor_rename.rs` | Sheet rinominati nell'`Editor` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8f) |
| `rename-sheets`, `rename-sheets-excel` | xls | Lo stesso `rename-sheets.xlsx` salvato in xls, con in più pivot da intervallo, da nome dello Sheet, da nome del Workbook e da più intervalli, un consolidamento, una query da testo e link di ogni forma; e lo stesso file dopo le stesse rinomine in Excel; log in `generation-log-rename-sheets-xls.json`. I test sono in `tests/editor_xls_rename.rs` | Sheet rinominati nell'`Editor` in xls ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8t) |
| `remove-sheets`, `remove-sheets-excel` | xlsx | Fogli `uno`, `due`, `tre`, `quattro`, `cinque` e il foglio grafico `grafico`; `cinque` cita `tre` solo in modi che Excel ripara (intervalli 3D, `INDIRECT`, un link), e `tre` ha grafico, pivot, commento, nomi suoi e la visualizzazione personalizzata; e lo stesso file dopo aver tolto `tre` in Excel; log in `generation-log-remove-sheets.json`. I test sono in `tests/editor_remove.rs` | Sheet tolti nell'`Editor` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8g) |
| `remove-sheets`, `remove-sheets-excel` | xls | `remove-sheets.xlsx` salvata come xls, e lo stesso file dopo aver tolto `tre` in Excel; log in `generation-log-remove-sheets-xls.json`. Il test è in `tests/editor_xls_remove.rs` | Sheet tolti nell'`Editor` in xls ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8u) |
| `insert-cells`, `insert-cells-excel` | xlsx | Fogli `rows`, `columns` e `delete`, con righe e colonne con Style, altezza o larghezza, nascoste e raggruppate, e lo stesso file dopo aver inserito una riga o una colonna dopo ognuna e averne cancellate; in `generation-log-insert-cells.json` ciò che Excel rifiuta alla fine della griglia. I test sono in `tests/editor_moves.rs` | Righe e colonne inserite e cancellate nell'`Editor` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9b) |
| `move-formulas`, `move-formulas-excel` | xlsx | Fogli `data`, `use` ed `end`: Formule, anche condivise e di altri fogli, e nomi definiti con area e titoli di stampa, e lo stesso file dopo aver inserito e cancellato righe e colonne in ogni foglio; in `generation-log-move-formulas.json` le Formule e i nomi dopo ogni passo. I test sono in `tests/editor_moves.rs` e in `formula/rename.rs` | Righe e colonne inserite e cancellate (§9.6), i riferimenti |
| `move-applied`, `move-applied-excel` | xlsx | Un foglio per caso, `c01`–`c14`, con la stessa Formula in una formattazione condizionale e in una convalida (`c11` e `c12` citano `data`, quindi stanno in `extLst`), `scales` con scala di colori, barra di dati, convalida a elenco e con due Formule, e lo stesso file dopo aver inserito o cancellato righe e colonne in ogni foglio; in `generation-log-move-applied.json` 50 casi, con ciò che resta di ognuno. I test sono in `tests/editor_moves.rs` e in `formula/applied.rs` | Righe e colonne inserite e cancellate (§9.6), convalide e formattazioni condizionali |
| `move-links`, `move-links-excel` | xlsx | Sparkline (`lines`: un gruppo di tre, uno con le date, dati di un altro foglio e di un nome), un gruppo e un link esterno in righe che si cancellano (`gone`), link su una o più Cell, interni, a un nome ed esterni (`links`), e lo stesso file dopo aver inserito e cancellato righe e colonne in Excel; nel log le Cell nuove accanto a una sparkline, i dati cancellati e dove porta ogni forma di un link |
| `move-blocks`, `move-blocks-excel` | xlsx | Unioni (`merges`), matrici classiche e dinamiche (`arrays`, e `gone` in righe che si cancellano), tabelle dati a uno e a due input (`table`, `two`, `gone table`), e lo stesso file dopo aver inserito e cancellato righe e colonne in Excel; in `generation-log-move-blocks.json` 40 casi, uno per cartella di lavoro, con ciò che resta o `refused`. I test sono in `tests/editor_blocks.rs` | Righe e colonne inserite e cancellate (§9.6), unioni, matrici e tabelle dati |
| `move-pivots`, `move-pivots-excel` | xlsx | Pivot con due filtri affiancati e selezionata (`filters`), due sulla stessa cache (`two`), una che ha per sorgente un nome (`named`), e lo stesso file dopo aver inserito e cancellato righe e colonne in Excel, anche nella sorgente (`data`); in `generation-log-move-pivots.json` 44 casi, uno per cartella di lavoro, con il posto e la sorgente che restano o `refused`. I test sono in `tests/editor_pivots.rs` | Righe e colonne inserite e cancellate (§9.6), pivot |
| `move-tables`, `move-tables-excel` | xlsx | Tabelle: con totali, colonne calcolate, filtro e ordinamento (`data`), una che perde tutte le righe di dati (`empty`), una che se ne va e una sorgente di una pivot (`gone`, `pivot`), una che perde i totali (`totals`), una senza intestazione (`bare`), Formule che le citano (`use`), e lo stesso file dopo aver inserito e cancellato righe, e colonne fuori dalle tabelle, in Excel; in `generation-log-move-tables.json` 68 casi, anche di colonne, con le tabelle e i nomi che restano o `refused`. I test sono in `tests/editor_tables.rs` | Righe e colonne inserite e cancellate (§9.6), tabelle |
| `move-table-columns`, `move-table-columns-excel` | xlsx | Tabelle con due filtri, un ordinamento su due colonne, colonne calcolate e totali (`data`), una che perde la colonna filtrata (`few`), una senza intestazione (`bare`), Formule e un nome che le citano (`use`), e lo stesso file dopo aver inserito e cancellato colonne dentro le tabelle, in Excel. I test sono in `tests/editor_tables.rs` | Colonne inserite e cancellate dentro una tabella (§9.6) |
| `move-drawings`, `move-drawings-excel` | xlsx | Forme delle tre ancore in mezzo alle Cell e sui loro bordi, linee senza altezza, una forma col testo di una Cell e due grafici per foglio, e lo stesso file dopo aver inserito e cancellato righe (`rows`), colonne (`columns`), tutte e due (`both`) e tutte le righe sotto le forme (`gone`), in Excel. I test sono in `tests/editor_drawings.rs` | Disegni e grafici con righe e colonne inserite e cancellate (§9.6) |
| `normal-font-calibri11`, `-calibri12`, `-aptosnarrow11`, `-aptosnarrow12`, `-arial10`, `-arial11`, `-verdana10`, `-calibri20` | xlsx (`-verdana10` anche xls e ods) | Un font Normal per file, con le larghezze 0, 0,5, 1, 2, 8,43, 10, 15,5, 50, 100, 255 | Maximum Digit Width di ogni font ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3c, [#39](https://github.com/zen-sol/cellstream/issues/39)) |
| `normal-font-style`, `-first-font`, `-upper-case`, `-no-size`, `-no-row-height`; `-style-xf`, `-first-font`, `-cell-xf`; `-default-style`, `-named-default`, `-no-font` | xlsx; xls; ods | Workbook che nominano più di un font, scritti a mano da `scripts/normal_font_probes.py` e non risalvati | Quale font conta per le larghezze (11.3c) |
| `text-sections` | xlsx, ods (`-by-sign`: solo xlsx) | Un Number Format per riga del foglio `sections`: in A il formato, in B–E 1234,5678, −1234,5678, 0 e `abc` con quel formato; `@` in ogni sezione di 1–4, con le lettere A–D che dicono quale sezione si vede, anche con condizioni, date e `General`. `text-sections-by-sign.xlsx` è l'ods con `value()>0` al posto di `value()>=0`, come lo scrive cellstream, aperto e risalvato da Excel. In `generation-log-text-sections.json` ciò che Excel mostra, digitato e riaperto | Quale sezione usa Excel con `@` nella seconda o nella terza ([#631](https://github.com/zen-sol/cellstream/issues/631), vedi sotto) |
| `spill-probes-…` | xlsx | Le prove di [#523](https://github.com/zen-sol/cellstream/issues/523) 8.16, con `make-fixtures.ps1 -Only spill-probes` (Excel 16.0.20625): `typed` costruito in Excel; `written` scritto dallo script con le parti che scrive cellstream e `excel-written` la copia risalvata da Excel; log in `generation-log-spill-probes.json` | `#` come operando di `:`, `,` e dell'intersezione (vedi sotto) |
| `array-kinds` | xlsx, ods, xls | Foglio `kinds`, A1:A3 = 3, 1, 2: C1 ed E1 formule matrice classiche (una Cell e tre), G1, I1 e K1 dinamiche digitate con `Formula2`; log in `generation-log-array-kinds.json` | Tipo e intervallo delle Formule matrice ([#176](https://github.com/zen-sol/cellstream/issues/176); vedi sotto) |
| `array-classes` | xls | Foglio `probes`, come `formula-probes`: una Formula matrice classica di una Cell per riga, con dati in `data`; il dump è [`array-classes-dump.txt`](array-classes-dump.txt), log in `generation-log-array-classes.json` | Le classi delle `Ptg` in un record `Array` ([#176](https://github.com/zen-sol/cellstream/issues/176), §9.2) |
| `array-constants` | xls | Foglio `probes`: per riga il nome e una Formula con costanti matrice, le ultime cinque matrici classiche; il dump è `array-constants-dump.txt`, scritto da `python -I scripts/xls_formula_dump.py`, coi `Continue`. Via COM `FormulaArray` rifiuta testi oltre 255 caratteri (`cse-long`). Log in `generation-log-array-constants.json` | La classe di `PtgArray`, la forma di `PtgExtraArray` e i suoi `Continue`, i limiti di Excel ([#122](https://github.com/zen-sol/cellstream/issues/122)): Excel salva `#VALUE!` oltre 256 colonne o 1.800 di peso, e non riapre un xls con un `Array` seguito da `Continue` (provato a mano il 2026-12-24 con un xlsx convertito, Excel 16.0.20625) |
| `array-kinds-written` | xlsx | Scritto dallo script con le parti di cellstream più `xl/metadata.xml` preso da `array-kinds.xlsx`: `SORT` in una `<f>` normale e in `t="array"`, con e senza `cm="1"`, con `ref` intero o di una Cell sola | Come Excel apre ogni forma |
| `written-arrays-resaved` | xlsx, xls, ods | Le Formule matrice scritte da cellstream con 99 in ogni Cached Result (esempio `written_arrays`), ricalcolate e risalvate da Excel, ognuna nel suo formato: A1:A3 = 3, 1, 2, classiche in C1, E1:E3 e I1:K1, dinamiche in G1:G3 e, senza intervallo, in M1; log in `generation-log-written-arrays.json` | Tipo, intervallo e valori ricalcolati (vedi sotto) |
| `compact-records-resaved` | xls, xlsx | L'xls dell'esempio `compact_records`, coi record `RK`, `MulRk` e `MulBlank` di cellstream, aperto e risalvato da Excel con `make-fixtures.ps1 -Only compact-records` (informazioni personali rimosse): in `numbers` 10 Number per riga (i limiti di un `RkNumber`, valori che non ci stanno, i centesimi fino a 2), in `blanks` dieci Cell vuote; due riempimenti a colonne alterne; log in `generation-log-compact-records.json` | Excel apre i record senza riparazione e legge gli stessi valori (spec §9.2) |
| `merged-arrays-resaved` | xlsx | Scritto dallo script con le parti di cellstream, perché i Writer rifiutano il caso (spec §5.2), e risalvato da Excel: celle unite sopra matrici classiche (E1:E3 con D3:E4, G1 con G1:G2) e una dinamica (I1 con I1:I2); stesso log | Come Excel tratta un'unione su una matrice |
| `wildcards-written`, `wildcards-written-resaved` | ods; xlsx | L'ods dell'esempio `wildcards` (`COUNTIF` e `MATCH` di `Ind*`, Cached Result 99), aperto, ricalcolato e risalvato da Excel con `make-fixtures.ps1 -Only wildcards`; log in `generation-log-wildcards-ods-checklist.json`, con i `excel-02-values.ods` ed `excel-11-formulas.ods` risalvati il 2026-12-27 | Con `table:use-wildcards` le due Formule valgono 2 e 2 (§9.3) |
| `immediate-calls` | xlsx, ods, xls (`-written`, `-resaved`: solo xlsx) | Una chiamata immediata, `LET` o `LAMBDA` per riga del foglio `calls` (A il testo, B 1, 2, 3, C la Formula), col nome `g` e il foglio `S1`; `-written` è l'xlsx riscritto da cellstream con 99 in ogni Cached Result (esempio `immediate_calls`), `-resaved` la copia che Excel ne risalva; log in `generation-log-immediate-calls.json` | Le forme di #203 e #790 in ogni File Format ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.9 R15; vedi sotto) |
| `optional-parameters` (solo con `-Only`) | xlsx, ods, xls (`-written`: solo xlsx) | Parametri facoltativi di `LAMBDA` nel foglio `calls`, con le colonne di `immediate-calls`; `-written` è l'xlsx riscritto da cellstream con 99 in ogni Cached Result (esempio `immediate_calls`); log in `generation-log-optional-parameters.json` | La forma `[b]` e il prefisso `_xlop.` ([#616](https://github.com/zen-sol/cellstream/issues/616); vedi sotto) |
| `array-continue` (solo con `-Only`) | xls | Una formula matrice con 950 costanti, messa in un xlsx di Excel, che Excel apre e salva in xls con un `Array` seguito da `Continue` e non riapre; log in `generation-log-array-continue.json` | Il rifiuto di `LimitExceeded` di §9.2 ([#122](https://github.com/zen-sol/cellstream/issues/122)) |
| `libreoffice-reopen` (solo con `-Only`) | solo log | Ciò che Excel mostra delle Formule di [`../libreoffice/spill-probes-typed.ods`](../libreoffice/README.md): `#NOME?` in tutte e otto, per i nomi `_xlfn.` in minuscolo; log in `generation-log-libreoffice-reopen.json` | L'eccezione del lettore ods ([#799](https://github.com/zen-sol/cellstream/issues/799)) |
| `limits/` | xlsx, xls, ods | File scritti dallo script (`concat.xls` e `conditions.xls` salvati da Excel, il secondo coi Number Format cambiati nei byte) ai limiti dei Writer: `<f>` di 8.192 e 8.193 caratteri coi prefissi (`prefixed-`) e prima dell'escape (`escaped-`), ods con la Formula di 8.191–8.193, i numeri di condizione (`condition-`), `<mergeCells>` prima e dopo `<sheetData>` (`merge-`), `CONCAT` con 30 e 31 argomenti; ciò che Excel apre, in `limits` di `generation-log-limits.json` | Il Writer accetta e rifiuta ciò che dice il log ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.9 R16; vedi sotto) |
| `xf-ext/` | xls, xlsx | Un xls salvato da Excel coi record cambiati da `scripts/xf_ext_probes.py`, e l'xlsx che Excel ne risalva: `XFCRC` col crc (`crc`) o il conteggio (`count`) sbagliato, assente (`no-crc`), dopo l'`XFExt` di B1 (`ext-first`), due (`two-crc-bad-first`, `-last`); `Theme` vuoto con le versioni 124226 e 123820; in `cells` le righe 2–3 con un secondo `XFExt` dello stesso XF, in B2 anche un colore del font per il font di Normal, 4–5 l'automatico, 6 una sfumatura | Gli stessi colori dall'xls e dall'xlsx (§9.2, [#792](https://github.com/zen-sol/cellstream/issues/792) 10.9 R17; vedi sotto) |
| `editing/` (solo cartella) | xlsx, xls, ods | I file dell'Editing (spec §9.6): salvati da Excel, risalvati da LibreOffice (`recalc-libreoffice`) e copie cambiate a mano da `scripts/editing_probes.py`; log in `generation-log-editing.json`, ciò che mostra LibreOffice in `editing/libreoffice.json`, i test in `tests/editing_fixtures.rs` | Le caselle della [Fase 12](https://github.com/zen-sol/cellstream/issues/889) |
| `underline` | xlsx, ods, xls | Foglio `underline`: in A il nome e in B 12,5, con le quattro sottolineature una per riga (singola, doppia, singola contabile, doppia contabile) | L'xls dà gli stessi Style dell'xlsx; l'ods di Excel, e quello di LibreOffice dall'xlsx, salvano le contabili come `single` e `double` (§5.3, [#792](https://github.com/zen-sol/cellstream/issues/792) 10.9 R18) |
| `script`, `script-ods` | xlsx, ods, xls; xlsx, ods | Foglio `script`: in A il nome e in B 12,5, in apice, in pedice, in apice sottolineato e barrato, e normale; `script-ods.ods` è scritto a mano da `scripts/indent_probes.py`, una forma di `style:text-position` per riga, il suo xlsx ciò che Excel ne legge | Apice e pedice ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.9a, [#35](https://github.com/zen-sol/cellstream/issues/35)) |
| `rich-text`; `rich-text-written`, `rich-text-written-resaved`, `rich-text-empty-run-middle`, `-end` | xlsx, ods, xls; xlsx | Foglio `runs`, in A i tratti digitati in Excel: grassetto, colore, apice e pedice, un tratto che toglie il grassetto, il sottolineato o il colore della Cell, un a capo, un colore del tema, un testo tutto in grassetto. `-written` è scritto da `scripts/rich_text_probes.py`, una forma di `<r>` che Excel non scrive per riga (nome in D), in A, B e C con tre font della Cell; `-resaved` ciò che Excel ne legge. `-empty-run-*` hanno un tratto `<t></t>` in mezzo (Excel non lo apre) o in fondo | Rich Text ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.9c, [#35](https://github.com/zen-sol/cellstream/issues/35)) |

## Fatti ricavati dalle fixture

Ricavati il 18 novembre 2026 da Excel 16.0 build 20527, interfaccia italiana, 96 DPI. Pixel in `generation-log.json`.

### Larghezze delle colonne

| Caratteri richiesti | Pixel | `width` (xlsx) | `coldx` (xls) | ods | Excel mostra |
|---|---|---|---|---|---|
| 0 | 0 | `0` + `hidden="1"` | 0, nascosta | 0cm | 0 |
| 0,5 | 6 | 0.85546875 | 219 | 0.15875cm | 0,5 |
| 1 | 12 | 1.7109375 | 438 | 0.3175cm | 1 |
| 2 | 19 | 2.7109375 | 694 | 0.502708…cm | 2 |
| 8,43 (default) | 64 | nessun `<col>` | nessun `ColInfo` | 1.693333…cm | 8,43 |
| 10 | 75 | 10.7109375 | 2742 | 1.984375cm | 10 |
| 15,5 | 114 | 16.28515625 | 4169 | 3.01625cm | **15,57** |
| 50 | 355 | 50.7109375 | 12982 | 9.392708…cm | 50 |
| 100 | 705 | 100.7109375 | 25782 | 18.653125cm | 100 |
| 255 | 1790 | 255.7109375 | 65462 | 47.360416…cm | 255 |

- **MDW a 96 DPI = 7 px** per Calibri 11, Arial 10 **e Aptos Narrow 11**: i tre file hanno valori identici.
- Excel **arrotonda prima al pixel intero**, poi converte. Da 1 carattere in su: `px = round(chars × MDW) + 5`; sotto 1: `px = round(chars × (MDW + 5))`. Poi `width = trunc(px / MDW × 256) / 256`. Per questo 15,5 diventa 114 px e Excel mostra 15,57. Applicando la formula di ECMA §18.3.1.13 senza arrotondare prima, Excel mostrerebbe 113 px (15,43).
- **`coldx` = `width` × 256**: il padding è incluso anche in xls.
- La regola **`MOD 8`** vale solo per la larghezza di default: 8 caratteri × 7 + 5 = 61 px, arrotondati al multiplo di 8, cioè 64 px (8,43). Una colonna larga quanto il default non si scrive (niente `<col>` né `ColInfo`).
- **ods** (dialetto di Excel): `style:column-width` = pixel padding incluso, convertiti in cm a 96 DPI.

### CodePage di `SummaryInformation` in xls

Excel **non scrive mai 1200**. Usa CodePage 1252 se il testo ci sta, altrimenti **65001 (UTF-8)**, sempre con stringhe `VT_LPSTR`. `DocumentSummaryInformation` resta in 1252. Il record BIFF `CodePage` del Workbook vale sempre 1200. Decisione conseguente: cellstream scrive sempre 65001 (revisione di [Proprietà del documento nella v1](https://github.com/zen-sol/cellstream/issues/27)).

### Document Properties in ods (dialetto di Excel)

- Le parole chiave vengono spezzate sulle virgole in più `meta:keyword`, **con lo spazio iniziale**: `uno`, ` due`, ` tre`.
- Author va in `meta:initial-creator`, LastAuthor in `dc:creator`.

### Formule in ods (dialetto di Excel, `function-names` e `formulas`)

[`ods-formulas-dump.txt`](ods-formulas-dump.txt), scritto da `python -I scripts/ods_function_names.py --dump`, mette accanto per ogni Formula il testo dell'`<f>` xlsx e il `table:formula` ods; è l'oracolo dell'emettitore OpenFormula ([Fase 6, 6.5](https://github.com/zen-sol/cellstream/issues/357)).

- 143 funzioni cambiano nome (la tabella in `src/formula/ods_functions.rs`); più nomi Excel possono dare lo stesso nome OpenFormula: `CHIDIST` e `CHISQ.DIST.RT` danno entrambi `LEGACY.CHIDIST`, `NORM.DIST` e `NORMDIST` danno `NORMDIST`, mentre `CEILING.MATH` dà `CEILING` e `CEILING` dà `COM.MICROSOFT.CEILING`.
- `BETA.DIST(x,α,β,cum)` diventa `BETADIST(x;α;β;0;1;cum)`: l'unica chiamata di cui Excel cambia gli argomenti.
- Le costanti logiche restano `FALSE` e `TRUE`, senza parentesi; i parametri di `LET` e `LAMBDA` sono `_xlpm.x`.
- `FORECAST.ETS`, `FORECAST.LINEAR`, `AMORDEGRC`, `GET.FIELD` e altri sette nomi escono come sono, anche se la Parte 4 §6 non li ha.
- Uno Sheet `Altro foglio` diventa `table:name="Altro_foglio"`, e un riferimento a esso `[Altro_foglio.A1]`, senza `$`.
- LibreOffice, convertendo la stessa xlsx ([libreoffice/function-names.ods](../libreoffice/function-names.ods)), fa il contrario per i nomi moderni: `COM.MICROSOFT.CEILING.MATH`, `COM.MICROSOFT.NORM.DIST`, e scrive in minuscolo con `_xlfn.` le funzioni che non conosce.

### Formule rilette da ods (`ods-reopened`, Excel 16.0, 2026-11-29)

[`ods-reopened-dump.txt`](ods-reopened-dump.txt), scritto da `python -I scripts/ods_function_names.py --reopened`, mette accanto per ogni Formula il `table:formula` dell'ods salvato da Excel e l'`<f>` che Excel scrive quando riapre quell'ods e lo salva in xlsx; è l'oracolo del parser OpenFormula ([Fase 6, 6.6](https://github.com/zen-sol/cellstream/issues/357)).

- **Dove due nomi Excel danno lo stesso nome OpenFormula, Excel rilegge sempre il nome moderno**: `LEGACY.CHIDIST` → `CHISQ.DIST.RT`, `LEGACY.NORMSINV` → `NORM.S.INV`, `NORMDIST` → `NORM.DIST`, `STDEV` → `STDEV.S`, `RANK` → `RANK.EQ`, e così per tutte le 32 coppie; un file salvato con `CHIDIST` torna quindi `CHISQ.DIST.RT`.
- `BETADIST(1;1;1;0;1;1)` torna `BETA.DIST(1,1,1,1,0,1)`: il quarto argomento OpenFormula diventa il quinto, il sesto (cumulativa) il quarto.
- `COM.MICROSOFT.X` torna `X`; `COM.MICROSOFT.ANCHORARRAY([.E1])` e `COM.MICROSOFT.SINGLE([.A1:.A3])` tornano `_xlfn.ANCHORARRAY(E1)` e `A1:A3` con l'implicit intersection, cioè `E1#` e `@A1:A3`.
- Riferimenti: `[.#REF!]` → `#REF!`, `[Altro_foglio.#REF!]` → `Altro_foglio!#REF!`, `[.A1]:[.#REF!]` → `A1:#REF!`, il 3D `['data'.A1:'S3'.B2]` → `'data:S3'!A1:B2`, `[data.A1]:INDEX(…)` → `data!A1:INDEX(…)`.
- Nomi: `$$Rate` → `Rate`, `$$my.rate` → `my.rate`, `'data'.$$Local` → `data!Local`. Excel scrive `$$` davanti a ogni nome, anche a un `Identifier`.
- Spazi e a capo restano come sono (`SUM( [.A1]; [.A2] )` → `SUM( A1, A2 )`, `1+` LF `2`); `TRUE` e `FALSE` senza parentesi tornano Bool, `TRUE()` e `FALSE()` tornano chiamate.
- Lo Sheet `Altro foglio`, che Excel ha rinominato `Altro_foglio` salvando l'ods, resta `Altro_foglio`.
- `=LAMBDA(x,x+1)(1)` non arriva nell'ods: Excel salva la Cell senza `table:formula`.

### Oracolo del lettore ods (dialetto di Excel, [Fase 6, 6.15](https://github.com/zen-sol/cellstream/issues/357))

`tests/ods_oracle.rs` legge ogni ods di questa cartella e la sua xlsx con la facciata e scrive in uno snapshot (`tests/snapshots/ods_oracle/`) le differenze, raggruppate per attributo. Quelle degli ods di Excel vengono tutte dal file, non dal lettore:

- **Larghezze**: l'ods dà una larghezza a ogni colonna fino a `XFD` (64 px quelle di default), l'xlsx solo alle colonne con `<col>` (§9.3).
- **Sheet**: `Altro foglio` è `Altro_foglio`, anche nelle Formule che lo citano.
- **Error Value costanti**: Excel scrive `table:formula="of:=#NULL!"`, che si rilegge come costante, senza Formula ([#355](https://github.com/zen-sol/cellstream/issues/355)); `#SPILL!` e `#CALC!` diventano `#VALUE!`, che ODF ha.
- **Date**: Excel scrive ogni Date come `office:date-value="2025-01-21T00:00:00"`, che si rilegge Date perché il suo data style non ha l'ora (§9.3, decisione dell'utente in 6.15); i microsecondi (`NOW()`, 1903-05-18 13:37:37,92) non arrivano nell'ods.
- **Duration negativa**: in `styles` la durata −1234,5 giorni è un `float`, che si rilegge Duration come dall'xlsx (§9.3, [#792](https://github.com/zen-sol/cellstream/issues/792) 10.2c).
- **Number Format**: i data style dicono meno dell'Excel: niente `\` davanti a spazi e trattini, `m/d/yyyy` e `m/d/yyyy h:mm` (ID 14 e 22) sono le date della lingua di Excel (`dd/mm/yyyy`, `dd/mm/yyyy hh:mm`), la valuta `"€"` diventa `[$€]`.
- **Style**: ogni bordo ha il suo colore (nero dove l'xlsx dice automatico); `hair` e i tratto-punto diventano `Thin`, che ODF non distingue; `centerContinuous` e `distributed` orizzontali diventano `Left`, `justify` e `distributed` verticali spariscono; la protezione è un attributo solo (`style:cell-protect`), quindi una cella con solo `locked` o solo `hidden` nell'xlsx ha entrambi nell'ods.
- **Colori di tema**: l'ods dà l'RGB che Excel risolve, 1–2 per canale diverso da quello che calcoliamo dall'xlsx in 11 riempimenti e 11 font ([#214](https://github.com/zen-sol/cellstream/issues/214)).
- **Formule**: le 32 funzioni con due nomi Excel tornano col nome moderno (`CHIDIST` → `CHISQ.DIST.RT`, `BETA.DIST` con sei argomenti), come le rilegge Excel (`ods-reopened` sopra); `=A1:A3` in una matrice dinamica è `=@A1:A3`.

### Data style di Excel (`number-formats`, Excel 16.0)

[`number-formats-dump.txt`](number-formats-dump.txt), scritto da `python -I scripts/number_formats_dump.py`, mette accanto per ogni riga il Number Format (il `formatCode` dell'xlsx, o per un ID predefinito la stringa del log) e i data style che Excel scrive nell'ods, rinominati `N`, `NP0`...; è l'oracolo del traduttore Number Format → data style ([Fase 6, 6.7](https://github.com/zen-sol/cellstream/issues/357)), in `number_format/ods.rs`.

- **Sezioni**: l'ultima è lo stile, le altre stili applicati con `style:map`: `value()>=0` per la prima di 2, `value()>0` e `value()<0` per 3, anche `value()=0` per 4; una condizione prende il posto del segno. Una sezione senza cifre (`"zero"`, o vuota) è un `number:text-style`.
- **Testo**: dopo un intero senza decimali va dentro il numero, in `number:embedded-text` alla posizione 0 (`(0)`, `#,##0,"K"`, `"-"??\ [$€-410]`); dopo i decimali è un `number:text`.
- **Lingua**: `[$-410]` dà `number:language="it" number:country="IT"` sullo stile, e anche sul `number:currency-symbol`; per `[$€]` senza LCID e per `[$-1FFF]` Excel scrive la sua lingua, e tiene `[$-1FFF]0.00` nell'xlsx come `[$]0.00`.
- Le date e le ore predefinite si scrivono nella lingua di Excel: `h:mm` (ID 20) ha le ore lunghe, `#,##0.00_);[Red](#,##0.00)` (ID 40) ha `-` al posto delle parentesi e nessuno spazio.
- Fuori dal sottoinsieme Excel scrive comunque qualcosa (`mmmmm` come `mmm`, `A/P` come `AM/PM`, le ere e i calendari con `number:calendar`), salvo `[>100]0;[>10]0.0;[>1]0.00;@`, che rifiuta: la Cell resta `General` e la riga manca da `numberFormats`.

### `@` nella seconda o nella terza sezione (`text-sections`, Excel 16.0.20625)

- `@` è ammesso solo nell'ultima sezione: Excel rifiuta `@;0.00`, `0.00;@;0.0`, `@;@` e ogni altra forma con `@` prima dell'ultima, e la Cell resta `General`.
- La sezione con `@`, ovunque stia, è per i testi; i Number prendono le altre: in `"A "0.00;"B "@` tutti la prima (`-A 1234,57`, `A 0,00`), in `"A "0.00;"B "0.00;"C "@` i negativi la seconda e lo zero la prima, in 4 sezioni lo zero la terza.
- Un Number che nessuna condizione prende (`[>100]"A "0.00;"B "@` con 0 o −1234,57) si mostra `####`, non col formato del testo.
- In ods `0.00;-0.00;@` ha `value()>=0` e `value()<0`, e riaperto è `[>=0]0.00;[<0]"-"0.00;@`; con `value()>0` e `value()<0`, come scrive cellstream, Excel mostra gli stessi testi, zero compreso, e riapre il formato senza condizioni.

### Dialetto csv di Excel (impostazioni italiane)

- Separatore = separatore di elenco di Windows (`;`), **anche con "CSV UTF-8"**, che aggiunge il BOM. La variante "CSV (delimitato da separatore di elenco)" è in cp1252 e sostituisce con `?` i caratteri che non ci stanno.
- Righe terminate da CRLF, a capo dentro un campo come LF da solo; virgolette solo se servono; CRLF anche dopo l'ultima riga.
- Excel scrive il **testo mostrato a schermo**, non il valore: decimali con la virgola (`-7,25`), `General` con al massimo 5 cifre significative in notazione scientifica (`9,0072E+15`, `2,2251E-308`: perdita di dati), `VERO`/`FALSO`, Error Value localizzati (`#VALORE!`, `#N/D`), date e ore formattate (`21/01/2025`, `36:00:00`). L'apostrofo di `'00123` sparisce.

### Csv aperti da Excel (`csv-probes`, Excel 16.0.20625)

Il confronto con la spec §9.4 è della [Fase 5, 5.2](https://github.com/zen-sol/cellstream/issues/321); i casi in cui Excel la smentiva sono stati decisi dall'utente (Q16 del [grilling](https://github.com/zen-sol/cellstream/issues/320)).

- **Via COM `Local = false` non vuol dire inglese**: Excel usa il locale del chiamante, e su Windows italiano divide sul `;`. Serve `InvokeMember` con il locale en-US, e gli argomenti per nome, perché `InvokeMember` rifiuta `Type.Missing`.
- **Tolleranze come in §9.4**: il testo dopo una virgoletta di chiusura si accoda (`"a"b"c"` → `ab"c"`, `"a" ` → `a `); una virgoletta che non apre il campo è un carattere (` "a"`, `a""b`); il backslash non è speciale (`"a\"b"` → `a\b"`); CR da solo e a capo misti chiudono il record, LF seguito da CR fa un record vuoto; gli a capo fra virgolette restano come sono; nessun trim; un record vuoto o di soli delimitatori non ha Cell ma conta per gli indici.
- **Virgoletta mai chiusa**: Excel la tollera e il campo prende tutto fino alla fine del file (`b\r\nc,d\r\ne,f\r\n`); §9.4 resta su `Corrupt`.
- **Riga `sep=`**: consumata anche con `SEP`, con uno spazio prima o dopo, dopo il BOM, con LF, CR, tab, `|`, da sola a fine file, e fra virgolette (`"sep=;"`); `sep="` usa la virgoletta come delimitatore; `sep=;;` e `sep=` alla seconda riga sono dati. §9.4 segue Excel, salvo `sep="`.
- **`ID` all'inizio**: via COM, con gli avvisi spenti, `ID,name` si apre come csv. Non prova che Excel non avvisi del SYLK col doppio clic.
- **Le forme del writer** (`types`) tornano col tipo giusto: Number (`1E-07`, `1E+21`), `TRUE`/`FALSE`, tutti gli Error Value noti (anche `#n/a`, `#GETTING_DATA`, `#SPILL!`), Date, DateTime con lo spazio (non con la `T`) e con la frazione, Duration (`36:30:00`, `0:30:00`). Restano String `0099-01-01` e le Duration negative; `-0` diventa `0`; 2^53+1 si tronca a 15 cifre; un campo fra virgolette (`"1"`, `"01"`) è comunque un Number.
- **Excel riconosce molto più di §9.4** (spec: solo le forme del writer): `01`, `.5`, `1.`, `+1`, `"1,000"`, `5%`, `$5`, spazi attorno, `true`, `12:30`, `24:00:00`.
- **Formule**: `=1+1`, `+x` e `-x` diventano Formule, `@x` no; con `'=1+1` (`escapeFormulas`) l'apostrofo resta visibile.
- **Il test** `tests/csv_excel.rs` ([Fase 5, 5.14](https://github.com/zen-sol/cellstream/issues/321)) legge ogni probe con la Type Inference, e per quelli aperti in italiano con `,` decimale, `;`, le date giorno/mese/anno con `/` e `.` per le migliaia ([#323](https://github.com/zen-sol/cellstream/issues/323)), e lo confronta con `csvProbes` del log: un Number a 15 cifre significative, Date, DateTime e Duration dal Number Format che Excel ha dato al campo. Le differenze attese stanno in una tabella, ognuna con la regola di §9.4, e il test controlla che ognuna sia davvero una differenza. Legge anche `values-utf8.csv` e `values-local.csv` (in windows-1252) con le impostazioni italiane: `VERO` e gli Error Value tradotti restano String, `#NULL!`, `#DIV/0!` e `#NUM!` sono Error Value, un'ora del giorno è una Duration.
- **Aperto in italiano** (`types-it`): la virgola decimale, i separatori delle migliaia e le date `01/03/2024` sono Number e date, mentre `1.5`, `TRUE` e `#N/A` restano String. Un csv del nostro writer con le forme inglesi, aperto col doppio clic in italiano, perde quindi Bool ed Error Value ([#323](https://github.com/zen-sol/cellstream/issues/323)).

### Le checklist riscritte e rilette (Fase 4, 4.24 e 4.35)

Il test `tests/xls_checklist.rs` riscrive i file della checklist della Fase 1 con le stesse funzioni dell'esempio (`examples/common/xls_checklist.rs`) e li confronta, letti, con le `excel-NN-*.xls` risalvate da Excel ([Fase 4, 4.35](https://github.com/zen-sol/cellstream/issues/178)): Value, Style, Formule, larghezze, celle unite e Document Properties coincidono, tranne ciò che Excel cambia salvando:

- **Document Properties**: `modified` diventa l'ora del salvataggio, e anche `created` se mancava; in `01-properties.xls`, l'unico con le informazioni personali, l'autore dell'ultima modifica diventa `cellstream`.
- **Number Format** di `03-styles.xls`: il formato personalizzato `mm-dd-yy` diventa `mm\-dd\-yy`, e `dd/mm/yyyy` diventa il formato predefinito 14 (la data breve dell'Excel italiano), che si legge `m/d/yyyy`, come lo definisce Excel (spec §5.3.1). Le Cell restano Date.
- **`09-fat-109.xls` e `10-fat-110.xls`**: 18.530 e 18.699 righe di 20 numeri, la Cell alla riga r e colonna c vale r × 20 + c; il test le confronta con questa regola, perché riscriverle con la ricerca dell'esempio è troppo lento.

In xlsx (`tests/xlsx_checklist.rs`, [Fase 4, 4.24](https://github.com/zen-sol/cellstream/issues/178)), con `examples/common/xlsx_checklist.rs`, gli stessi confronti sui file della Fase 2 (`01`–`10`) e della Fase 3 (`11`–`16`, comprese le copie oltre i limiti che Excel apre) danno, oltre alle proprietà e ai due Number Format di `03-styles` (righe 102 e 103):

- **`#GETTING_DATA`** di `02-values.xlsx` è salvato da Excel come `#N/A` (in xls resta `#GETTING_DATA`).
- **La descrizione** di `10-carriage-return-entity.xlsx`, col ritorno a capo, non c'è più: Controlla documento > Rimuovi tutto l'ha tolta insieme ai dati personali. Il ritorno a capo nella Cell si rilegge.
- **Formule di `11-formulas.xlsx`** riscritte da Excel: `data!B2:A1` diventa `data!A1:B2`; `data:S3!A1` diventa `'data:S3'!A1` (`S3` si legge come una cella; il lettore xls dà già gli apici); in `=SUM( data!A1 , data!A2 )` sparisce lo spazio prima della `,`; `DATA!A1` prende le minuscole dello Sheet; `=""` scritto senza Cached Result torna con la stringa vuota.
- **Ricalcolo**: oltre al foglio *Recalc*, la copia con la costante da 256 caratteri dà 256 (cellstream aveva lasciato il 255 dell'originale).

In ods (`tests/ods_checklist.rs`, [Fase 6, 6.24d](https://github.com/zen-sol/cellstream/issues/357)), con `examples/common/ods_checklist.rs`, gli stessi confronti sui sei file della Fase 6. Oltre alle Document Properties e al ricalcolo del foglio *Recalc*, ecco cosa cambia Excel:

- **Larghezze**: ogni colonna senza larghezza, fino alla fine della griglia, prende la larghezza predefinita di Excel (64 px con Calibri 11).
- **Testo**: il TAB (`<text:tab/>`) diventa uno spazio.
- **Duration negativa**: resta com'è, perché dalla [#792](https://github.com/zen-sol/cellstream/issues/792) 10.2c è un `float` in giorni; come `time` diventava `#VALUE!` ([#433](https://github.com/zen-sol/cellstream/issues/433)).
- **Style**:
  - un bordo senza colore diventa nero;
  - un bordo `Hair` (`0.06pt solid`) si legge, e si risalva, come `thin`; le altre misure di §5.3, `2.49pt double` compreso, restano;
  - un font da 10,3 punti diventa da 10 (in xlsx Excel lo tiene);
  - l'allineamento verticale `bottom` diventa `automatic`, cioè nessuno.
- **Una Date con `[h]:mm:ss`**: cellstream ne scrive il seriale (`float`, spec §9.3), ed Excel lo risalva come Duration (45352 giorni, `PT1088448H`). Gli altri Number Format che non sono una data (`0.00`, `@`, una valuta…) restano come scritti; fino al 2026-12-23 cellstream scriveva un `date`, ed Excel ne ignorava il formato ([#435](https://github.com/zen-sol/cellstream/issues/435)).
- **Nomi di Sheet**: gli spazi diventano `_` (`Many_merges`, `Altro_foglio`), anche nelle Formule che li citano, come negli ods che Excel salva da sé.
- **Formule**:
  - `data!B2:A1` diventa `data!A1:B2`;
  - `=F2:F3 F3:F4` diventa `COM.MICROSOFT.SINGLE(…)` nel file, che il lettore mostra come `=@(F2:F3 F3:F4)`.

### Formule in xls (`formula-probes.xls`, Excel 16.0.20527)

Ricavati dai record `Formula` del foglio `probes` ([#106](https://github.com/zen-sol/cellstream/issues/106)); la riga N è la prova N dello script, nell'ordine in cui la elenca.

- **Classi delle Ptg.** Al livello più alto e in un parametro `val`, un riferimento è di classe value (`PtgRef3d` 0x5A, `PtgArea3d` 0x5B, `PtgRef` locale 0x44). In un parametro `ref / val` (SUM, INDEX, VLOOKUP, MATCH, COUNTIF) e `ref` (ISREF, ROWS) è di classe reference (0x3A, 0x3B, `PtgArea` 0x25). In un parametro che accetta una matrice (SUMPRODUCT, MMULT) è di classe array (0x7B), e la classe array scende negli operandi di un operatore (`SUMPRODUCT(A*B)`). `SUM(A1:A3*2)` dà invece `PtgArea3d` di classe value: intersezione implicita, risultato `#VALUE!`. Una funzione che restituisce un riferimento (INDEX, OFFSET, INDIRECT) dentro un parametro `ref / val` è `PtgFuncVar` di classe reference (0x22); al livello più alto è di classe value (0x42/0x41). MMULT dentro SUM è `PtgFunc` di classe array (0x61).
- **`PtgAttr`.** IF: `PtgAttrIf` dopo la condizione, `PtgAttrGoto` dopo ogni ramo, poi `PtgFuncVar`. CHOOSE: `PtgAttrChoose` con la tabella degli offset e un `PtgAttrGoto` dopo ogni scelta. Gli offset di `rgOffset` si contano dal suo inizio: il primo vale 2·(scelte + 1), quello dopo la scelta n arriva oltre il suo `PtgAttrGoto` (risolve la contraddizione di [MS-XLS] segnalata nella research). SUM con un solo argomento: `PtgAttrSum` (0x19 0x10) al posto di `PtgFuncVar`. Funzioni volatili (NOW, RAND, OFFSET, INDIRECT): `PtgAttrSemi` in testa e `fAlwaysCalc` = 1.
- **Flag.** `fClearErrors` = 1 su ogni Formula; `chn` contiene valori di Excel (cache, si può scrivere 0).
- **`DBCell` oltre 65.535 byte** (`excel-rgdb-overflow.xls`). Quando l'offset di `rgdb` non sta in 2 byte, perché una riga ha più di 65.535 byte di Cell, Excel scrive 0 (`[0x0028, 0x0000, 0x000E]` invece di 65.613 per la seconda riga); l'offset seguente riparte giusto dalla riga lunga.
- **BOF e ricalcolo.** Il BOF di ogni substream ha `verXLHigh` e `verLastXLSaved` = 8, un valore che la tabella di [MS-XLS] 2.4.21 non elenca (arriva a 7, Excel 2013), `rupBuild` 0x4F5A e `rupYear` 0x07CD. Il Globals Substream contiene `RecalcId` con `dwBuild` = 0x000EEA35: senza, Excel ricalcola tutto all'apertura (checklist della Fase 3).
- **Token Mem.** Unione tra parentesi, intersezione e `:` con un INDEX: `PtgMemFunc` (0x29) con la lunghezza della sottoespressione.
- **Spazi.** `PtgAttrSpace` (0x19 0x40) prima del token che segue gli spazi.
- **Costanti.** Interi 0–65.535: `PtgInt`; gli altri numeri `PtgNum`; `PtgBool`, `PtgErr`, `PtgStr`; argomento mancante `PtgMissArg`; matrice: `PtgArray` di classe array con i valori in `RgbExtra`.
- **Righe e colonne intere.** `A:A` è un `PtgArea3d` con le righe 0–65.535; `1:1` con le colonne 0–255.
- **Limiti.** Con 9 livelli di funzioni annidate o 31 argomenti, Excel scrive al posto della Formula `PtgErr` `#VALUE!` (mantenendo il Cached Result): 8 livelli e 30 argomenti sono il massimo, come in spec §9.2.
- **Collegamenti.** Un solo `SupBook` del Workbook stesso con `ctab` = numero di Sheet e `cch` = 0x0401; nell'`ExternSheet`, un `XTI` per ogni coppia di Sheet in ordine di prima comparsa.
- **Cached Result.** Una String lunga va in `String` più `Continue`: ogni `Continue` comincia con `fHighByte`, la divisione cade tra due caratteri, ed Excel riempie i record fino a 8.220 byte (non 8.224). La stringa vuota (`=""`) è `FormulaValue` di tipo 3, "blank string", senza record `String`.

Il dump si rigenera con [`scripts/xls_formula_dump.py`](../../../../../scripts/xls_formula_dump.py) (`python -I scripts/xls_formula_dump.py formula-probes.xls > formula-probes-dump.txt`). Rigenerata il 2026-11-20 con la seconda serie: le righe 0–61 restano uguali salvo `chn`, i risultati di NOW e RAND e due byte inutilizzati dei `SerErr` nella costante matrice della riga 47.

**Seconda serie** (righe 62–101, [#102](https://github.com/zen-sol/cellstream/issues/102) Q36–Q40; nessuna Formula rifiutata):

- **Parametri array.** Classe array per i parametri matrice di MDETERM, MINVERSE, MMULT, SUMPRODUCT, SUMXMY2, SUMX2MY2, SUMX2PY2, CHITEST, CORREL, COVAR, FORECAST (y e x noti), FTEST, INTERCEPT, PEARSON, RSQ, STEYX, SLOPE, TTEST (le due matrici), PROB (x e probabilità) e MODE. Classe value invece per VALUE, TRANSPOSE, TYPE e TRUNC, e per i parametri scalari di FORECAST, TTEST e PROB, anche se ricevono un intervallo: l'ipotesi della research vale per 20 funzioni su 24.
- **Propagazione.** Dentro un parametro array una funzione annidata diventa di classe array e così i suoi argomenti: `SUMPRODUCT(ABS(data!A1:A3))` dà l'area 0x7B e `PtgFunc` 0x61. In un parametro `ref / val` una funzione di valore resta value con i suoi argomenti: `SUM(ABS(data!A1:A3))` dà 0x5B e 0x41.
- **IF e CHOOSE in un parametro `ref / val`.** `PtgFuncVar` di classe reference (0x22), con i rami di classe reference (0x3B): `SUM(IF(…,data!A1:A3,data!B1:B3))`, `SUM(CHOOSE(1,…))`. Al livello più alto (riga 25) IF è di classe value ma un ramo riferimento resta reference (0x3A).
- **Sotto un operatore.** `INDEX(data!A1:B3,2,1)+1`: INDEX di classe value, il suo primo argomento reference. `-data!A1:A3`: area di classe value.
- **Intervalli al contrario.** `B2:A1`, `$B2:A$1`, `C:A`, `3:1` si scrivono in ordine, ogni estremo col proprio `$` (`$B2:A$1` → righe 0–1, colonne 0x4000 e 0x8001).
- **`#REF!`.** `'Altro foglio'!#REF!` è `PtgRefErr3d` (0x5C) con quattro byte a 0. `=#REF!` da solo è `PtgRefErr` di classe value (0x4A), non `PtgErr`. `SUM(A1:#REF!)` è `PtgMemErr` (0x27: `err` = 0x17, tre byte inutilizzati a 0, `cce`) attorno a `PtgRef` 0x24, `PtgRefErr` 0x2A e `PtgRange`, non `PtgMemFunc`.
- **Volatili.** TODAY, CELL e INFO hanno `PtgAttrSemi` e `fAlwaysCalc` come NOW, RAND, OFFSET e INDIRECT. In CELL il secondo argomento (`ref`) è di classe reference.

**Terza serie** (righe 102–116, [#102](https://github.com/zen-sol/cellstream/issues/102) Q42–Q44; nessuna Formula rifiutata; rigenerata il 2026-11-21, righe precedenti invariate salvo NOW, RAND e TODAY):

- **Funzioni che restituiscono una matrice** in un parametro `ref / val`: TRANSPOSE, MINVERSE, FREQUENCY (`PtgFunc` 0x61), LINEST, LOGEST, TREND e GROWTH (`PtgFuncVar` 0x62) sono di classe array, come MMULT. I loro argomenti seguono il proprio parametro: in `SUM(TRANSPOSE(data!A1:A3))` l'area resta value (0x5B), in MINVERSE è array (0x7B), in FREQUENCY, LINEST, LOGEST, TREND e GROWTH è reference (0x3B).
- **Contesto array.** In un parametro array, INDEX, IF e CHOOSE sono di classe array (0x62). I loro parametri `ref / val` restano reference (0x3B), come quello di SUM in `SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)`, dove l'altro operando di `*` è array (0x7B). La condizione di IF resta value (0x5B) anche in contesto array: `SUMPRODUCT(IF(data!A1:A3>1,…))`.
- **`#REF!`** senza Sheet è sempre `PtgRefErr` nella classe della posizione: value sotto un operatore (`#REF!+1`) e in un parametro `val` (`ABS(#REF!)`), reference in un parametro `ref / val` (`SUM(#REF!)`, con `PtgAttrSum`).
- **IF al livello più alto** con un ramo intervallo: IF di classe value (0x42), il ramo reference (0x3B).

**Quarta serie** (righe 117–125, [#102](https://github.com/zen-sol/cellstream/issues/102) Q45–Q46; nessuna Formula rifiutata; rigenerata il 2026-11-21, righe precedenti invariate salvo i risultati volatili e i byte inutilizzati della riga 47):

- **Indice di CHOOSE** in contesto array: resta value (0x5B), anche sotto un operatore (`data!A1:A3*1`), come la condizione di IF.
- **Classe del token Mem**: quella della posizione. `PtgMemFunc` 0x49 al livello più alto (intersezione, unione, `:` con INDEX) e in un parametro `val` (`ABS(…)`), 0x69 in contesto array (`SUMPRODUCT(…)`), 0x29 in un parametro `ref / val`.
- **Token Mem annidati**: uno solo attorno all'espressione di riferimento più esterna. `SUM((data!A1,data!B1) data!A1)` dà `PtgMemFunc`, poi l'unione con `PtgParen`, poi l'intersezione.
- **`PtgMemArea`.** `=A1:A2 A2:A3`, con soli riferimenti locali, è `PtgMemArea` (0x46: quattro byte inutilizzati, qui non a 0, e `cce`) attorno alle due aree di classe reference e a `PtgIsect`. L'area risultante (A2) è precalcolata in `RgbExtra` come `PtgExtraMem` (2.5.198.61: `count` = 1, poi un `Ref8U` con righe 1–1 e colonne 0–0). Con riferimenti 3D (righe 30–32, 119–124) Excel scrive invece `PtgMemFunc`, perché [MS-XLS] 2.5.198.104 non ammette altro.

### Nomi in xls (`formula-names.xls`, Excel 16.0.20625)

Generata il 23 novembre 2026 con `-Only formula-names` ([Fase 4, 4.31f](https://github.com/zen-sol/cellstream/issues/178)); il dump è [`formula-names-dump.txt`](formula-names-dump.txt), stesso script. La riga N è la prova N di `Build-FormulaNames`.

- **`Lbl`.** Uno per nome; `PtgName` conta da 1 nell'ordine dei record. Un nome di Sheet ha `itab` = indice del `BoundSheet8` da 1. I predefiniti (`fBuiltin`) sono salvati col loro indice di un carattere: `Print_Area` 0x06, `Print_Titles` 0x07, `_FilterDatabase` 0x0D (nascosto, dall'AutoFiltro). Il nome verso il foglio poi cancellato ha `PtgRef3d` verso l'`XTI` con `itab` -1.
- **Funzioni nuove.** `IFERROR`, `CONCAT`, `XLOOKUP` (e `SINGLE` in `formula-probes.xls`) sono `Lbl` nascosti `_xlfn.…` (flag 0x000B: `fHidden`, `fFunc`, `fProc`), senza formula; la chiamata è `PtgName` del `Lbl`, gli argomenti, poi `PtgFuncVar` con `iftab` 0x00FF e `cparams` che conta anche il nome. Non `PtgNameX`/`ExternName`, come diceva la spec. Anche `IFERROR`, che in xlsx non ha prefisso, in xls ha `_xlfn.`. Gli argomenti sono al massimo 30 oltre al nome, quindi `cparams` arriva a 31, uno più di quanto Ftab dà a 0x00FF: `CONCAT` e `GCD` con 30 argomenti si salvano, con 31 diventano `PtgErr` (prova via COM, 10.1f).
- **Funzioni sconosciute** (`MYFUNC`, `OTHERFUNC`): `Lbl` senza formula, chiamati allo stesso modo. Anche un nome non definito (`Nowhere`) diventa un `Lbl` senza formula.
- **Analysis ToolPak** (`EDATE`, `NETWORKDAYS`): un `SupBook` di add-in (`cch` = 1, `virtPath` `:`), seguito da un `ExternName` per funzione **col nome nella lingua dell'interfaccia** (Excel italiano: `DATA.MESE`, `GIORNI.LAVORATIVI.TOT`); la chiamata è `PtgNameX` verso un `XTI` di quel `SupBook` (`itab` -2), poi `PtgFuncVar` 0x00FF. Il lettore dà il nome del file ([#241](https://github.com/zen-sol/cellstream/issues/241)).
- **Nomi di Sheet.** `=Local` sullo Sheet del nome è `PtgName`. `=names!Local` e `='Altro foglio'!Local` sono `PtgNameX` verso un `XTI` del `SupBook` del Workbook stesso con `itab` -2, e `nameindex` è l'indice del `Lbl` (contro [MS-XLS] 2.5.198.77, che conta gli `ExternName`).
- **Altro Workbook.** Il `SupBook` ha `virtPath` col solo nome del file (salvato nella stessa cartella), poi un `ExternName` per `ExtName`, con la sua formula (`PtgRef3d`); `='formula-names-other.xls'!ExtName` è `PtgNameX` verso un `XTI` di quel `SupBook` con `itab` -2. `='[formula-names-other.xls]ext'!A1` e la sua area sono `PtgRef3d`/`PtgArea3d` verso un `XTI` di quel `SupBook` con lo Sheet 0.
- **Foglio cancellato.** `=gone!A1` diventa `PtgRef3d` verso un `XTI` con `itab` -1 (Excel mostra `=#REF!A1`); un riferimento 3D che finiva sul foglio cancellato si accorcia (`data:'Altro foglio'`).
- **Spazi.** `PtgAttrSpace` davanti all'operando o alla parentesi che seguono; un a capo è `PtgAttrSpace` di tipo 0x01 ([#233](https://github.com/zen-sol/cellstream/issues/233)).
- **Rifiutate** da Excel al primo giro: un riferimento a un altro Workbook senza apici, con il trattino nel nome del file (`=[formula-names-other.xls]ext!A1`). Con gli apici lo script le scrive; nessuna prova rifiutata nella fixture salvata.

### Formule condivise in xls (`shared-formulas.xls`, Excel 16.0.20625)

Generate il 23 novembre 2026 con `-Only shared-formulas` ([Fase 4, 4.33](https://github.com/zen-sol/cellstream/issues/178)); i dump sono [`shared-formulas-dump.txt`](shared-formulas-dump.txt) e [`shared-formulas-resaved-dump.txt`](shared-formulas-resaved-dump.txt), stesso script. La prova N di `Build-SharedFormulas` sta nelle righe da 4N+1 a 4N+3 (contate da 0), colonne 4 e 5.

- **Quando.** Al primo salvataggio Excel condivide solo il blocco scritto con `Range.Formula`; i blocchi riempiti con Ctrl+R e Ctrl+D restano Formule normali, ma molte Cell copiate da Ctrl+D (non quelle con riferimenti ad altri Sheet, nomi o token che non si condividono) hanno già `fShrFmla` (0x0008) acceso, senza nessun `ShrFmla`. Riaperto e risalvato, condivide 11 blocchi. `fShrFmla` non basta quindi a dire che una Formula è condivisa: conta `PtgExp`. (In `formulas.xls`, invece, `Range.Formula` su `D1:D5` non era condiviso.)
- **Forma.** Il record `Formula` della prima Cell del gruppo ha anch'esso `PtgExp` verso sé stesso, seguito subito dal `ShrFmla` e poi, per un risultato String, dal record `String`. Tutte le Cell del gruppo hanno solo `PtgExp` (5 byte) verso la prima. `ref` copre il blocco, `cUse` conta le sei Cell.
- **Offset.** `PtgRefN`/`PtgAreaN` hanno la riga relativa su 16 bit (`FFFF` = −1) e la colonna relativa negli 8 bit bassi dei 14 di `ColRelNegU` (`FC` = −4 da E ad A, non `3FFC`): si spostano modulo 65.536 × 256. Le colonne intere hanno le righe 0 e 65.535 assolute e le colonne relative (`A:A` da E); le righe intere le colonne 0 e 255 assolute e le righe relative.
- **Cosa condivide.** Riferimenti relativi, misti e assoluti, aree, colonne e righe intere, `PtgRef` solo assoluti (`=$A$1*2`), Formule senza riferimenti (`=1+2`), un nome con un riferimento relativo (`PtgName` e `PtgRefN`), IF con risultato String.
- **Cosa non condivide**, anche risalvato, rispettando [MS-XLS] 2.5.198.118: riferimenti ad altri Sheet e 3D, unione, intersezione, costante matrice, token Mem; inoltre `=SUM($A2:B$2)` (area con la prima riga relativa e l'ultima assoluta), il blocco con un buco, quello con una Cell sovrascritta, la coppia di due Cell, i blocchi che escono dalla griglia di xls.
- **Bordi.** Copiati oltre la griglia di xls, `A65537` e `IW1` diventano `PtgRefErr`.
- **Aree al contrario.** `=SUM($A18:B$2)`, digitata con la prima riga sotto l'ultima, Excel la salva già girata: `=SUM($A$2:B18)`, l'unica Formula di E che non rilegge il testo di D.

### Formule matrice e tabelle dati (`array-formulas.xls`, Excel 16.0.20625)

Generate il 23 novembre 2026 con `-Only array-formulas` ([Fase 4, 4.34](https://github.com/zen-sol/cellstream/issues/178)); il dump è [`array-formulas-dump.txt`](array-formulas-dump.txt), stesso script.

- **`FormulaArray` via COM è nella lingua di Windows**, a differenza di `Formula`: al primo giro, con un Windows italiano, `IF(…,"big","small")` è stata rifiutata (il separatore è `;`) e `SUM`/`TRANSPOSE` sono diventati `Lbl` di nomi sconosciuti con `#NAME?`. Lo script ora passa en-US con `InvokeMember` (`Set-FormulaArray`), come per `NumberFormat`.
- **Matrici.** Ogni Cell ha solo `PtgExp` verso quella in alto a sinistra, che lo ha verso sé stessa; dopo il suo record `Formula` viene l'`Array` e poi, per un risultato String, il record `String`. `SUM` di un argomento è `PtgAttrSum`, le aree hanno la classe array (0x65). La matrice dinamica `=SEQUENCE(2,2)` è un `Array` su K13:L14 con `_xlfn.SEQUENCE` tramite `Lbl`. In xlsx sono tutte `t="array"`, anche la dinamica.
- **Tabelle dati.** La Formula che la tabella calcola (G2, F10, F13) è una Formula normale. Ogni Cell dei risultati ha solo `PtgTbl` con la riga e la colonna della prima; la prima è seguita dal record `Table`, il cui `ref` copre i soli risultati (G3:G6, G10:J10, G14:I16). In xlsx sono `t="dataTable"` senza testo, con `r1`, `r2`, `dt2D` e `dtr`.

### Formule matrice classiche e dinamiche (`array-kinds`, Excel 16.0.20625)

Provato il 2026-12-23 per [#176](https://github.com/zen-sol/cellstream/issues/176), con `make-fixtures.ps1 -Only array-kinds`.

- **xlsx.** Classica e dinamica sono entrambe `<f t="array" ref="…">`; la dinamica ha anche `cm="1"` sulla `<c>`, che porta alla parte `xl/metadata.xml` (`XLDAPR`, `fDynamic="1"`). È dinamica anche la `=SUM(A1:A3*A1:A3)` di una Cell sola digitata con `Formula2`. Le altre Cell dell'intervallo hanno solo il valore.
- **xls e ods.** Excel salva ogni dinamica come classica, con l'intervallo intero (in ods `table:number-matrix-*-spanned`, anche 1×1).
- **Matrici scritte da cellstream** (`written-arrays-resaved`, 10.9): Excel le apre in xlsx, xls e ods senza riparazione, con gli intervalli scritti, e ricalcola ogni 99. La dinamica senza intervallo si espande in M1:M3 in xlsx e resta in M1 in xls e ods.
- **Celle unite su una matrice** (10.7f; `merged-arrays-resaved.xlsx`, in xls e ods provate a mano coi file che cellstream allora scriveva): Excel apre senza riparazione, ma un'unione che esce dall'intervallo allarga la matrice (`E1:E3` con `D3:E4` diventa `D1:E4`, anche per una matrice di una Cell) e una dinamica di una Cell in un'unione dà `#SPILL!` in xlsx. L'allargamento è di ciò che Excel mostra (log): il file risalvato tiene i `ref` di prima. Un Error Value coperto da una matrice, nell'ods di Excel, non ha `table:formula`.
- **Formule in righe e Cell ripetute** (10.9, ods scritti a mano, senza fixture; Excel 16.0 e LibreOffice 26.8.3.1). Di una riga con `table:number-rows-repeated` che ha una Formula, matrice o no, Excel tiene la Formula nella sola prima copia e lascia vuote le altre; LibreOffice non apre il file ("source file could not be loaded"), mentre con soli valori lo apre. Di una Cell con `table:number-columns-repeated` e una Formula, tutti e due tengono la sola prima copia. Nessuno degli ods del corpus e delle fixture ha il caso.
- **`array-kinds-written.xlsx`, all'apertura.** Excel ricalcola:

| `<c>` | Excel mostra |
|---|---|
| `<f>` normale | `=@SORT(A1:A3)`, un solo valore |
| `cm="1"`, `t="array" ref="E1"` | `=SORT(A1:A3)` dinamica, si espande in E1:E3 |
| `cm="1"`, `t="array" ref="G1:G3"` | dinamica, G1:G3 |
| `t="array" ref="I1:I3"` | classica, I1:I3 |
| `t="array" ref="K1"` | classica, resta in K1 |

### Zip64 (Excel 16.0.20625, LibreOffice 26.8.3.1)

Provato il 2026-12-07 per la [Fase 8, 8.11 R9](https://github.com/zen-sol/cellstream/issues/523) ([#76](https://github.com/zen-sol/cellstream/issues/76)). Nessun file committato: le prove pesano centinaia di MB. Le entry di `excel-02-values.xlsx` e `.ods` sono state riscritte a mano in un nuovo ZIP (APPNOTE 6.3.10), con data descriptor e la entry principale (`sheet1.xml`, `content.xml`) in sei forme, piccola e riempita oltre 4 GiB non compressi; Excel via COM (`Workbooks.Open`, rifiuto o rapporti `error*.xml`), LibreOffice con `--convert-to csv`.

| Forma della entry | Excel xlsx | Excel ods | LibreOffice |
|---|---|---|---|
| Senza Zip64, fino a 4 GiB − 1 MiB | apre | apre | apre |
| **`local0`**: intestazione locale versione 45 con dimensioni 0 ed extra Zip64 (4.5.3) a zero, data descriptor con dimensioni a 8 byte (4.3.9.2), dimensioni nell'extra della central directory | apre, piccola e oltre 4 GiB | piccola sì, oltre 4 GiB no | apre |
| Come `local0`, ma con `0xFFFFFFFF` come dimensioni locali (quello che fa la crate `zip` con `large_file`) | **rifiuta**, anche piccola | rifiuta | apre |
| Come la precedente, con l'extra Zip64 anche nella central directory di una entry piccola | rifiuta | rifiuta | apre |
| Dimensioni vere nell'extra locale, senza data descriptor | apre | rifiuta | apre |
| Zip64 solo nella central directory, data descriptor a 4 byte | rifiuta | rifiuta | rifiuta |

- **Excel non apre nessun ods con una parte oltre 4 GiB**, in nessuna forma; LibreOffice sì.
- **Il riempimento conta.** Excel rifiuta una parte con un rapporto di compressione da zip bomb: 16 MiB di spazi si aprono, 64 MiB no. LibreOffice non legge un commento XML unico di centinaia di MB, né un archivio di circa 3,2 GB compressi anche senza Zip64 (1,6 GB sì). Le prove valide usano commenti da 1 KiB con 200 caratteri casuali, 700 MB compressi per 4,25 GiB.
- Decisione dell'utente: Zip64 solo dove serve e dove non cambia nulla per i file di oggi, cioè il `content.xml` dell'ods oltre 4 GiB, in forma `local0` (spec §9.3); in xlsx resta il limite di §9.1.

### `xlpm.`, `@`, `#` e `_LONGTEXT` (`xlpm-probes`, Excel 16.0.20625)

Provato il 2026-12-07 per [#575](https://github.com/zen-sol/cellstream/issues/575) 575.1, prima di cambiare il testo canonico.

**(a) Nomi col prefisso, digitati in Excel** (`xlpm-probes-xlpm-names.xlsx`):

- `Names.Add` **accetta** `xlpm.x`, `xlpm.` e `plain.x`, e rifiuta `_xlpm.x` ("La sintassi di questo nome non è corretta"). Nel file sono `<definedName name="xlpm.x">1</definedName>` e così via.
- `=xlpm.x` si salva com'è (`<f>xlpm.x</f>`) e vale 1: per Excel è un nome definito normale, non un parametro.
- `=_xlpm.x` si accetta, dà `#NAME?` e si salva `_xlpm.x` come Formula matrice dinamica (`cm="1"`); `=xlpm.x(1)` dà `#VALUE!` e si salva `xlpm.x(1)`.
- Excel **rifiuta** di scrivere `=LET(xlpm.x,1,xlpm.x+1)` e `=LAMBDA(xlpm.y,xlpm.y+1)(2)`: un parametro non può cominciare con `xlpm.`. `=LET(x,1,x+1)` si salva `_xlfn.LET(_xlpm.x,1,_xlpm.x+1)`.
- Quindi un nome che comincia con `xlpm.` è valido fuori da `LET`/`LAMBDA`: le decisioni Q1-bis e Q5 del grilling di #575 (rifiutarlo nel parser, toglierlo da ogni nome in lettura) lo romperebbero. Si torna al grilling (Q7-bis).

**(b) Un xlsx con le parti che scrive cellstream** (`xlpm-probes-dynamic-forms.xlsx`: niente `calcFeatures`, niente `cm`, niente `metadata.xml`, nessun risultato in cache), D1:D3 = 1, 2, 3 ed E1 = 5. Excel lo apre **senza riparazioni**, e mostra:

| Nel file | `Formula2` in Excel | Valore | Risalvato da Excel |
|---|---|---|---|
| `_xlfn.SINGLE(D1:D3)` | `=@D1:D3` | 1 | `D1:D3` |
| `SUM(_xlfn.SINGLE(D1:D3))` | `=SUM(@D1:D3)` | 2 | uguale |
| `_xlfn.SINGLE(D1:D3)+1` | `=@D1:D3+1` | 4 | `D1:D3+1` |
| `_xlfn.ANCHORARRAY(E1)` | `=@E1#` | `#REF!` (E1 non si espande) | uguale |
| `SUM(_xlfn.ANCHORARRAY(E1))` | `=SUM(E1#)` | `#REF!` | uguale |
| `_xlfn._LONGTEXT("a"×255,"b")` | `="a…ab"` | `LEN` 256 | uguale, `t="str"` |
| `_xlfn._LONGTEXT("a"×255,"a"×255,"c")` | `="a…ac"` | `LEN` 511 | uguale, `t="str"` |

- Lo stesso dopo `CalculateFull`. Nella copia risalvata Excel aggiunge `<xcalcf:calcFeatures>` (con `microsoft.com:Single`) e nessun `metadata.xml`.
- `@` al primo livello di una Formula che non si espande torna la forma di prima delle matrici dinamiche, come in `rich-errors` ([Fase 4](#fase-4-rich-errors-e-theme-colors-excel-16020625)).
- `#` al primo livello si mostra `=@E1#`: Excel aggiunge l'`@` dell'intersezione implicita, che nel file non c'è.

### `#` con `:`, `,` e l'intersezione (`spill-probes`, Excel 16.0.20625)

Provato il 2026-12-08 per [#523](https://github.com/zen-sol/cellstream/issues/523) 8.16: la campagna di fuzzing trovava `#` accanto a un operatore di riferimento che non si rileggeva dal testo xlsx. Con `make-fixtures.ps1 -Only spill-probes`; log in `generation-log-spill-probes.json`.

**(a) Digitate in Excel** (`spill-probes-typed.xlsx`, E1 = `=SEQUENCE(3)`, D1 = 10). Excel le accetta tutte:

| Digitata | Nel file | Valore |
|---|---|---|
| `=SUM(E1#:F5)` | `SUM(_xlfn.ANCHORARRAY(E1):F5)` | 6 |
| `=SUM(D1:E1#)` | `SUM(_xlfn.ANCHORARRAY(D1:E1))` | `#REF!` |
| `=SUM((E1#,D1))` | `SUM((_xlfn.ANCHORARRAY(E1),D1))` | 16 |
| `=SUM(E1# E2:F2)` | `SUM(_xlfn.ANCHORARRAY(E1) E2:F2)` | 2 |
| `=SUM(E1#:E1#)` | `SUM(_xlfn.ANCHORARRAY(E1):_xlfn.ANCHORARRAY(E1))` | 6 |
| `=SUM((E1#):F5)` | `SUM((_xlfn.ANCHORARRAY(E1)):F5)` | 6 |
| `=ROWS(E1#:F5)` | `ROWS(_xlfn.ANCHORARRAY(E1):F5)` | 5 |
| `=SUM(INDEX(E1#,1):F5)` | `SUM(INDEX(_xlfn.ANCHORARRAY(E1),1):F5)` | 6 |

- Quindi `_xlfn.ANCHORARRAY` è un operando di `:`, `,` e dell'intersezione, anche se non è fra le funzioni di `ref-function-call` di [MS-XLSX] 2.2.2.
- `D1:E1#` digitato è `(D1:E1)#`: il `#` va sull'intervallo intero.

**(b) Un xlsx con le parti che scrive cellstream** (`spill-probes-written.xlsx`, E1:E3 = 1, 2, 3 come valori). Excel lo apre **senza riparazioni** e mostra `=SUM(E1#:F5)`, `=SUM(D1:E1#)` per `SUM(D1:_xlfn.ANCHORARRAY(E1))`, `=SUM((D1,E1#))`, `=SUM(E1# E2:F2)` e `=SUM((E1#):F5)`; i valori sono `#REF!` perché E1 non si espande, come in `xlpm-probes`. Risalvato (`spill-probes-excel-written.xlsx`) il testo nel file non cambia.

- `D1:_xlfn.ANCHORARRAY(E1)` si mostra `D1:E1#`, lo stesso testo che digitato vuol dire `(D1:E1)#`: Excel mostra due Formule diverse con lo stesso testo. Decisione dell'utente: in lettura resta la chiamata (spec §5.2).

### Ordine e tipo delle schede (`sheet-kinds`, Excel 16.0.20625)

Generate il 2026-12-16 con `make-fixtures.ps1 -Only sheet-kinds,whole-grid` ([#738](https://github.com/zen-sol/cellstream/issues/738) 9.1); log in `generation-log-sheet-kinds-whole-grid.json` (`sheetKinds`: le schede viste da COM, `workbook.xml` e le relazioni dell'xlsx e dell'xlsm).

- **xlsx.** `<sheets>` elenca le cinque schede nell'ordine delle schede, ognuna con il suo `r:id`; il tipo sta solo nella relazione: `worksheet`, `chartsheet` (`chartsheets/sheet1.xml`), `dialogsheet` (`dialogsheets/sheet1.xml`). **Il macro sheet di Excel 4 salvato in xlsx diventa un foglio di lavoro** (relazione `worksheet`, `worksheets/sheet2.xml`, con la sua Cell), senza avviso perché lo script spegne gli avvisi.
- **xlsm.** Lo stesso Workbook salvato con le macro tiene il macro sheet: relazione `http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet`, parte `macrosheets/sheet1.xml`. Le altre schede come nell'xlsx.
- **xls.** Un `BoundSheet8` per scheda, nell'ordine delle schede: `dt` 0 per `work1`, `dialog` e `work2`, 2 per `chart`, 1 per `macro4`. Il dialog sheet si distingue solo dal `WsBool` del suo substream: `fDialog` acceso (0x04D1 contro 0x04C1 dei fogli di lavoro), come dice [MS-XLS] 2.4.28. Il `BOF` dei substream ha `dt` 0x0010 per fogli di lavoro e dialog sheet, 0x0020 per il chartsheet, 0x0040 per il macro sheet; il chartsheet non ha `WsBool`.
- **Modulo VB.** Excel non lo mette fra le schede: nessun `BoundSheet8` con `dt` 6, il modulo sta solo nello storage `_VBA_PROJECT_CUR` (COM non lo elenca fra gli `Sheets`). Nessuna fixture ha quindi un `dt` 6.

### Righe e colonne intere insieme in xls (`whole-grid`, Excel 16.0.20625)

Stessa generazione; log in `wholeGrid` (`Formula`, `Formula2` e testo mostrato appena digitate e dopo la riapertura, uguali). La riga N del dump è la prova N. Nel dump i byte di `PtgArea` (0x45 locale, 0x5B/0x3B 3D) sono `rwFirst`, `rwLast`, `colFirst`, `colLast`; nei 16 bit di colonna ([MS-XLS] 2.5.51 `ColRelU`) 0x4000 è la colonna relativa (`fColRel`), 0x8000 la riga relativa (`fRwRel`).

| Digitata | `colFirst` `colLast` | Excel mostra |
|---|---|---|
| `=A:IV` | 0x4000 0x40FF (colonne relative, righe assolute) | `=$1:$65536` |
| `=1:65536` | 0x8000 0x80FF (righe relative, colonne assolute) | `=1:65536` |
| `=$A:$IV` | 0x0000 0x00FF | `=$1:$65536` |
| `=$1:$65536` | 0x0000 0x00FF | `=$1:$65536` |
| `=A:$IV` | 0x4000 0x00FF | `=A:$IV` |
| `=$1:65536` | 0x0000 0x80FF | `=$1:65536` |
| `=data!A:IV` | 0x4000 0x40FF | `=data!$1:$65536` |
| `=data!1:65536` | 0x8000 0x80FF | `=data!1:65536` |
| `=data!A1:IV65536` | 0xC000 0xC0FF | `=data!1:65536` |
| `=data!$A$1:$IV$65536` | 0x0000 0x00FF | `=data!$1:$65536` |

- Excel scrive `=A:IV` come ogni colonna intera (righe 0–65.535 assolute, colonne coi loro `$`) e lo rilegge come righe intere coi `$` delle righe: `=$1:$65536`, come la regola di lettura di spec §9.2. **Excel stesso quindi non rilegge `=A:IV`**.
- L'eccezione è `=A:$IV`: con i `$` delle due colonne diversi Excel la mostra come colonne intere, coi `$` delle colonne. Le altre, con i `$` delle colonne uguali (entrambi o nessuno), come righe intere coi `$` delle righe.
- `ROWS(data!A:IV)` = 65.536; `SUM(data!A:IV)` e `SUM(data!1:65536)` = 5. Al livello più alto le prove sono intersezioni implicite (`Formula2` con `@`), circolari quelle locali: il valore 0 non conta.
- `data!A:A` ha 0x4000 0x4000 (righe assolute), `data!1:1` 0x8000 0x8000 (colonne assolute), come in `formula-probes`.

### Unione e intersezione (`reference-operators`, Excel 16.0.20625)

Generate il 2026-12-22 con `make-fixtures.ps1 -Only reference-operators` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.1b); log in `referenceOperators`. In xls le Ptg sono quelle dentro `PtgMemArea`, seguite da `PtgAttrSum`; `a`, `b`, `c` sono `PtgArea`.

| Cell | Formula | Risultato | Ptg in xls | ods |
|---|---|---|---|---|
| A1 | `=SUM((K1:K3,K1:K2 K2:K3))` | 121 | `a b c PtgIsect PtgUnion PtgParen` | `([.K1:.K3]~[.K1:.K2]![.K2:.K3])` |
| A2 | `=SUM(((K1:K3,K1:K2) K2:K3))` | 120 | `a b PtgUnion PtgParen c PtgIsect PtgParen` | `(([.K1:.K3]~[.K1:.K2])![.K2:.K3])` |
| A3 | `=SUM((K1:K2 K2:K3,K1:K3))` | 121 | `a b PtgIsect c PtgUnion PtgParen` | `([.K1:.K2]![.K2:.K3]~[.K1:.K3])` |
| A4 | `=SUM((K1:K3,(K1:K2 K2:K3)))` | 121 | `a b c PtgIsect PtgParen PtgUnion PtgParen` | `([.K1:.K3]~([.K1:.K2]![.K2:.K3]))` |

- **L'intersezione lega più dell'unione**: A1 vale quanto A4, non quanto A2, e le Ptg di xls lo confermano. ECMA-376-1 §18.17.2.2 elenca l'unione prima; la nota 1 di ODF 1.4 Parte 4 §5.5 dice come Excel.
- Excel tiene le parentesi come sono digitate, in ogni formato, e non ne aggiunge.
- **`={TRUE,0}`** (A5, matrice dinamica su A5:B5): in ods `of:={TRUE;0}`, senza le parentesi di `TRUE()`; in xls una Formula matrice (`PtgArray`).

### Nomi degli Sheet senza maiuscole (`sheet-names`, Excel 16.0.20625)

Generata il 2026-12-23 con `make-fixtures.ps1 -Only sheet-names` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.4b). Il test è `sheet_names_are_the_same_as_in_excel` in `tests/reader.rs`.

- **Lo stesso nome**: `é`/`É`, `ß`/`ẞ`, `Σ`/`σ`/`ς`, `Ǆ`/`ǅ`/`ǆ`, `k`/kelvin, `å`/ångström, `ω`/ohm, `ᾳ`/`ᾼ`, `Ⅷ`/`ⅷ`, `Ａ`/`ａ`, `Ε`/`ϵ`, `Ι`/U+1FBE.
- **Nomi diversi**: `Straße`/`STRASSE`, `ﬁn`/`FIN`, `ŉ`/`ʼN`, `ı`/`I`, `ı`/`i`, `İ`/`i`, `İ`/`I`, `İ`/`ı`, `S`/`ſ`, il segno micro e le due mu, `Β`/`ϐ`, `Θ`/`ϑ`, `Θ`/`ϴ`, e le due forme di una lettera georgiana, cherokee, fonetica (`ɡ`) o oltre il BMP (`𐐨`/`𐐀`).
- Excel non normalizza (`é` e `e` con l'accento combinante sono diversi) e distingue la larghezza (`A`/`Ａ`) e i kana (`あ`/`ア`).

### String vuota (`empty-string`, Excel 16.0.20625)

Generate il 2026-12-23 con `make-fixtures.ps1 -Only empty-string` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.4d); log in `emptyString`. Il test è `an_empty_string_is_not_blank_in_excel` in `tests/reader.rs`.

- **xlsx e xls**: Excel conserva la stringa vuota come voce della SST (`<si><t/></si>`; in xls un `LabelSst` verso una voce di 0 caratteri), e riaperto il file `ISBLANK(A1)` è ancora FALSE.
- **ods**: scrive `office:value-type="string"` con `<text:p/>`, ma riaprendo il file la Cell è vuota (`ISBLANK(A1)` TRUE).
- **La riparazione della Fase 1** (`02-values.xls`, [#64](https://github.com/zen-sol/cellstream/issues/64)) veniva dal BOF: un xls di cellstream con un `LabelSst` verso una voce vuota si apre con `verXLHigh` e `verLastXLSaved` = 7 (`empty-sst-bof7.xls`) e non si apre con 0 (`empty-sst-bof0.xls`), come la Formula `=""` della Fase 3. Un xls di Excel coi campi di versione azzerati si apre lo stesso.

### Cell ripetute (`repeated-cells`, Excel 16.0.20625)

Generate il 2026-12-23 con `make-fixtures.ps1 -Only repeated-cells` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.3d); log in `repeatedCells`. Excel apre l'xls senza rifiutarlo, e di più Cell nello stesso posto ne tiene una, con il suo Style:

- fra Cell vuote l'ultima (A1, A11, A14);
- fra una vuota e una con un contenuto quella con il contenuto, prima o dopo (A2, A3, A17);
- fra due con un contenuto la prima, anche se una è una Formula (A4–A8, A20);
- un `MulBlank` su una Cell vuota la sostituisce (A9:C9); un `MulRk` la cui prima voce cade su una Cell con un contenuto si perde per intero: B10 e C10, che nessun altro record scrive, restano senza Cell. Excel si ferma alla prima voce che cade su un contenuto, in un `MulRk` e in un `MulBlank`: le voci prima restano (A23, A24), quelle dopo si perdono (C23, C24).

Una prova a parte, senza fixture (un xls salvato da Excel coi byte cambiati, 2026-12-23, [#792](https://github.com/zen-sol/cellstream/issues/792) 10.9 R3), sulle Formule condivise e matrice, dove cellstream non fa come Excel (spec §9.2):

- con la master scartata perché il suo posto è già preso, Excel mostra `=#REF!` nelle Cell che puntano a lei e perde i loro valori; cellstream tiene i valori, con `formula()` `None`;
- una Cell che nel file viene dopo la sua master e nella griglia prima, Excel la legge con la Formula; cellstream dà `None`.

### Riferimenti ad altri Workbook (`external-links`, Excel 16.0.20625)

Generate il 2026-12-24 con `make-fixtures.ps1 -Only external-links` ([#174](https://github.com/zen-sol/cellstream/issues/174), [#792](https://github.com/zen-sol/cellstream/issues/792) 10.7g). Il test è `a_reference_to_another_workbook_gives_its_value_only` in `tests/reader.rs`.

- Excel apre l'xlsx senza rifiutarlo e **ricalcola all'apertura**: con il Workbook irraggiungibile mostra `#REF!` (`#NAME?` per il nome `[1]!Nome`) al posto del Cached Result, anche quando il file non ha cambiato nulla.
- Con la cache dei valori esterni nella parte `externalLink` (`<sheetDataSet>`) mostra i valori della cache: 7 e 8. Il testo di una Formula non ha quella cache, quindi cellstream non può riscriverla: legge il valore e `formula()` è `None` (spec §5.2).

### File del corpus (`corpus-probes`, Excel 16.0.20625)

- `readxl/tests/testthat/sheets/encryptSHA512.xlsx`, con la FAT più lunga del file: Excel chiede la password (con una sbagliata risponde «La password fornita non è corretta»), e cellstream senza password dà `Encrypted` (spec §9.2) e con la password lo legge ([Fase 11, 11.8](https://github.com/zen-sol/cellstream/issues/827)).
- `poi/test-data/spreadsheet/53984.xls`, coi `ColInfo` dopo i dati e le Cell fuori ordine: Excel lo apre, un foglio, `A3:H211`, con le larghezze di quei `ColInfo`.

### Spazi delle Formule in xls (`formula-spaces`, Excel 16.0.20625)

Generata il 2026-12-23 con `make-fixtures.ps1 -Only formula-spaces` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.8a, per [#99](https://github.com/zen-sol/cellstream/issues/99) e [#233](https://github.com/zen-sol/cellstream/issues/233)); log in `formulaSpaces` (`typed`, `entered`: come Excel la mostra appena digitata, `reopened`: come la mostra riaprendo l'xls). Il dump si rigenera con `python -I scripts/xls_formula_dump.py formula-spaces.xls generation-log-formula-spaces.json > formula-spaces-dump.txt`: per ogni Formula il testo digitato, quello mostrato alla riapertura, le Ptg e i byte dell'Rgce, dove `[space 4 x3]` è un `PtgAttrSpace` di tipo 4 con `cch` 3, `space-semi` un `PtgAttrSpaceSemi`, `semi` un `PtgAttrSemi`. Nelle prove ogni posizione ha di solito un numero di spazi diverso, che la identifica.

**`entered` e `reopened` sono uguali in ogni prova**: ciò che si perde si perde alla digitazione, non nel salvataggio in xls.

Dove sta ogni gruppo di spazi (tipo per spazi / a capo). Il token sta sempre prima della Ptg indicata, che nell'Rgce viene dopo gli operandi:

| Posizione nel testo | Tipo | Prima di quale Ptg |
|---|---|---|
| prima di un operando (riferimento, costante, nome, matrice costante, argomento mancante), anche a inizio Formula, dopo un operatore, dopo `(` e dopo `,` | 0 / 1 | la Ptg dell'operando |
| prima di un operatore binario, dell'unione, di `%`, di `-` e `+` unari | 0 / 1 | la Ptg dell'operatore |
| prima del nome di una funzione | 0 / 1 | `PtgFunc`, `PtgFuncVar` o `PtgAttrSum`, non il primo argomento |
| prima della `(` di `PtgParen` | 2 / 3 | `PtgParen` |
| prima della `)` di `PtgParen` | 4 / 5 | `PtgParen` |
| **prima della `)` di una chiamata** | 4 / 5 | la Ptg della chiamata; se l'ultimo argomento è un operatore o una chiamata, vedi sotto |

- **La chiamata usa i tipi 4 e 5 senza `PtgParen`**, contro la lettera di [MS-XLS] 2.5.198.40 e 2.5.198.104 (`expression` ammette solo 0, 1 e 6). Il tipo 6 non compare in nessuna prova.
- **Quando più gruppi stanno prima della stessa Ptg.** Per `PtgParen`: 2 poi 4 (`=  (   J1    )` → `[0 x3] Ref [2 x2] [4 x4] Paren`). Per una chiamata: 4 poi 0 (`=  ABS(   J1    )` → `[0 x3] Ref [4 x4] [0 x2] Func`).
- **Il tipo 4 segue l'ultimo operando, non precede per forza la chiamata.** Se l'ultimo argomento è un'espressione, il 4 della chiamata sta prima dello 0 e della Ptg del suo operatore: `=SUM(  J1   +    J2     )` → `[0 x2] Ref [0 x4] Ref [4 x5] [0 x3] Add sum`; così anche con `:` e con l'intersezione. Se l'ultimo argomento finisce con `)` (parentesi o chiamata), sta dopo la sua Ptg: `SUM(  (   J1    )     )` → `… [4 x4] Paren [4 x5] sum`. Con un operatore si riconosce perché un operatore non ha tipo 4.
- **IF e CHOOSE.** Il 4 e lo 0 della chiamata stanno prima dell'ultimo `PtgAttrGoto`, non fra questo e `PtgFuncVar`; lo spazio di un argomento sta dopo il `PtgAttrIf`, il `PtgAttrChoose` o il `PtgAttrGoto` precedente.
- **Argomento mancante.** I suoi spazi sono di tipo 0 o 1 prima di `PtgMissArg`, anche per l'ultimo, prima di `)`: `=SUM(J1,  )` → `Ref [0 x2] MissArg FuncVar`. Una chiamata senza argomenti ha il 4 (`=PI(  )` → `[4 x2] Func`).
- **Funzioni chiamate col nome.** Con le funzioni nuove (`PtgName` di `_xlfn.…`) e dell'Analysis ToolPak (`PtgNameX`) il primo spazio dopo `(`, cioè quello della prima Ptg del primo argomento, sta **prima del nome**, e lo spazio prima della funzione sta prima di `PtgFuncVar`: `=  IFERROR(   J1    ,     J2      )` → `[0 x3] Name Ref [0 x5] Ref [4 x6] [0 x2] FuncVar/3`. Con una funzione sconosciuta (`NOSUCH`, `PtgName` di un nome senza `_xlfn.`) è il contrario: `[0 x2] Name [0 x3] Ref [0 x5] Ref [4 x6] FuncVar/3`. `=  SHEET(   )`, volatile, ha tutto prima del nome: `[space-semi 4 x3] [0 x2] Name FuncVar/1`.
- **Formule volatili.** Se la prima Ptg della Formula è uno spazio, questo diventa il `PtgAttrSpaceSemi` (0x19 0x41), con lo stesso tipo e numero, al posto del `PtgAttrSemi`; gli altri restano `PtgAttrSpace`. `=J1+  NOW()` → `semi Ref [0 x2] Func Add`.
- **Spazi e a capo insieme.** Excel tiene un solo numero di a capo e uno di spazi, e li mostra in quest'ordine: gli a capo, poi solo gli spazi **dopo l'ultimo a capo**. `J1+` 2 spazi, 2 LF, 3 spazi, LF, 4 spazi `J2` si mostra con 3 LF e 4 spazi. Nell'Rgce l'a capo viene prima (`[1] [0]`, `[5] [4]`), salvo prima della `(` di `PtgParen`: `[2 x3] [3 x1]`, mostrato comunque con l'a capo prima.
- **`cch` è un byte e va in overflow** alla digitazione: 256 spazi o a capo spariscono, 600 diventano 88, 300 prima di `)` diventano 44; 255 restano.
- **Intersezione.** Uno degli spazi è l'operatore: `PtgAttrSpace` ne conta uno di meno (2 spazi → `[0 x1] Isect`), e con uno solo non c'è. Con gli a capo, l'operatore è uno degli spazi dopo l'ultimo LF: LF e 2 spazi → `[1 x1] [0 x1] Isect`. Se dopo l'ultimo LF non ci sono spazi, il conto va sotto zero: `=SUM(J1:J2` LF `J2:J3)` → `[1 x1] [0 x255] Isect`, che Excel mostra con l'a capo e 256 spazi.
- **Operatore `:`.** Fra due celle è un `PtgArea` e i suoi spazi si perdono. Con `PtgRange` gli spazi sono di tipo 0 e 1 prima di `PtgRange` e del secondo operando; ma se a destra c'è una chiamata (INDEX), **quelli prima di `:` contano anche quelli dopo**: 3 prima e 4 dopo → `[0 x4] FuncVar [4 x5] [0 x7] Range`, mostrato con 7 e 4; 0 e 2 → 2 e 2. Lo stesso per gli a capo. Con una cella a destra il conto è giusto.
- **`#REF!`.** Il `PtgAttrSpace` prima di `PtgRefErr` c'è, ma Excel non lo mostra: `=  #REF!   +    1` si mostra `=#REF!   +    1`. Con `#N/A` (`PtgErr`) si vede.
- **Persi alla digitazione**: spazi e a capo in fondo alla Formula, prima della `,` di una chiamata (non dell'unione, dove sono di `PtgUnion`), dopo `!`, dentro una matrice costante.
- **Rifiutate da Excel**: uno spazio fra il nome della funzione e `(`, dentro `<=`, prima di `!`, fra `-` e il numero in una matrice costante; CR, CR LF, TAB e U+00A0 al posto di uno spazio. Con spazi prima di `=` (`  =J1`) è una String.
- **`=SUM((J1:J2)(J2:J3))`**, senza spazio, non è un'intersezione ma una chiamata immediata: `Area Paren Area FuncVar/2`. cellstream la rilegge `None` (§9.2).
- **Altre Formule.** Gli stessi token stanno nella formula di un nome (`Lbl`), in `Array` e nelle Formule riempite in giù (che qui Excel ha scritto intere, senza `ShrFmla`). `PtgMemFunc` e `PtgMemArea` vengono prima dello spazio del primo operando.

### Date, durate, bordi, colonne nascoste ed errori in ods (`ods-probes`, Excel 16.0.20625)

Generate il 2026-12-23 con `make-fixtures.ps1 -Only ods-probes` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.2a); log in `odsProbes`, senza riparazioni all'apertura. Le risposte di LibreOffice 26.8.3.1 allo stesso ods sono in `../libreoffice/written/ods-probes.*`. Le risposte dei due programmi, etichetta per etichetta, sono negli snapshot `probes_*` di `tests/ods_oracle.rs`.

**Date e DateTime** (`date`, con un Number Format)

- Con un formato che non è una data (`0.00`, General, `0%`, `@`) Excel ignora il formato e mostra la data breve; LibreOffice tiene il formato, tranne General, che diventa una data o un orario. Come `float` col seriale entrambi mostrano il formato chiesto.
- Con `[h]:mm:ss` tutti e due tengono il formato e salvano un `time`.
- Dal 1900-01-01 al 1900-02-28 il seriale di Excel è 1 in meno di quello di LibreOffice (1900-01-15: 15 e 16).
- **Il 1899-12-31 non è un errore**: Excel gli dà il seriale 0 e mostra `00/01/1900` (`1900-01-00`), e 0,545… per le 13:05:09; lo risalva `float`. **Dal 1899-12-30 in giù è `#N/A`**, con qualsiasi formato. LibreOffice legge tutte le date (1850-01-01 è -18260).

**Duration** (`time` e `float` in giorni)

- Un `time` con un formato che non è un orario, anche una data, Excel lo mostra `h:mm AM/PM` (`PT36H`: `12:00 PM`); come `float` mostra il formato chiesto.
- Un `time` negativo è `#N/A` con ogni formato; LibreOffice lo legge. Un `float` negativo tiene il valore: Excel mostra `####` coi formati di orario, LibreOffice con `[h]:mm:ss` mostra `-1:00:00`.
- Excel scrive le durate positive come `time` e **le negative come `float`**, col data style del formato: con `number:truncate-on-overflow="false"` per `[h]`, `[mm]` e `[ss]`, **senza** per `h:mm:ss`. LibreOffice le scrive tutte `time`.

**Bordi**

| `fo:border-left` | Excel | LibreOffice (xlsx) |
|---|---|---|
| `thin`, da `0.06pt` a `0.72pt` `solid` | thin | hair |
| da `0.73pt` a `1.5pt` `solid` | thin | thin |
| `1.76pt solid` | thin | medium |
| `2pt`, `2.25pt` `solid` | medium | medium |
| `2.49pt solid` | medium | thick |
| `3pt`, `thick` `solid` | thick | thick |
| `medium`, `solid` o `dashed` | medium | nessun bordo |
| `thin`, `0.74pt`, `1.76pt`, `2pt` e `2.49pt` `dashed` | dashed, dashed, dashed, mediumDashed, mediumDashed | hair, dashed, mediumDashed, mediumDashed, mediumDashed |
| `thin`, `0.74pt`, `1.76pt` `dotted` | dotted | hair, dotted, slantDashDot |
| `thin`, `0.74pt`, `2pt` `double` | double | hair |
| `2.49pt`, `3pt`, `thick` `double` | double | thin, thin, thick |

Un bordo senza colore si legge uguale. **LibreOffice legge una linea capillare fino a `0.72pt`**, non fino a `0.5pt`, che risalva come `0.51pt`.

**Colonne nascoste**: `table:visibility="collapse"` basta a tutti e due, senza stile, con uno stile senza larghezza, con `0cm` o con `2cm`.

**Error Value**: Excel mostra `of:=#N/A` come la Formula `=#N/A`, e l'errore senza `table:formula` come costante; salva entrambi con `of:=#N/A`, quindi nel suo ods la costante e la Formula digitata sono uguali. `=NA()`, `=(#N/A)` e `=1/0` restano tali. La costante `#REF!` aperta da `of:=#REF!` la risalva `of:=[.#REF!]`. LibreOffice tiene le formule, e senza `table:formula` la Cell resta vuota.

### Rientro e bordi diagonali (`indent`, Excel 16.0.20625)

Generate il 2026-12-24 con `make-fixtures.ps1 -Only indent` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3b); log in `indent`. I test sono `excel_styles_match_their_xlsx` (`src/xls/reader.rs`) e `ods_read_as_their_xlsx` (`tests/ods_oracle.rs`).

- **xlsx**: il rientro si tiene con ogni allineamento, fino a 255; 256, `-1`, `big` e `1.5` sono 0, senza riparazione.
- **xls**: `cIndent` arriva a 15; oltre, il valore vero è in `XFExt` (`extType` 0x000F). Con un rientro sopra 250 Excel salva un xls che poi non riapre, quindi `indent-limits` non ha l'xls.
- **ods**: un livello è 0,353 cm, arrotondato al più vicino (0,17 cm è 0, 0,18 cm è 1, 0,53 cm è 2), al massimo 250. A sinistra e con `General` conta solo `fo:margin-left`, a destra solo `fo:margin-right`; con centro, giustificato e riempi nessuno dei due. Salvando, Excel tiene il rientro solo a sinistra e a destra; `centerContinuous` e `distributed` diventano sinistra. `-0.1cm` è 0, ma `-1cm` è 250 e `5%` è 36.
- **Diagonali**: un solo bordo per i due versi. Senza verso o senza linea non c'è niente. Due diagonali diverse in ods prendono tutte e due quella di `style:diagonal-tl-br`; `hair` salvato in ods torna sottile.

### Apice e pedice (`script`, Excel 16.0.20625)

Generate il 2026-12-26 con `make-fixtures.ps1 -Only script` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.9a); log in `script`. I test sono `excel_styles_match_their_xlsx` (`src/xls/reader.rs`) e `ods_read_as_their_xlsx` (`tests/ods_oracle.rs`).

- **xlsx**: `<vertAlign val="superscript"/>` o `subscript`, dopo `<u/>` e prima di `<sz/>`; una Cell normale non ha l'elemento.
- **ods**: Excel scrive `style:text-position="33%"` e `-33%` nello stile della Cell. In lettura guarda solo il primo valore: `super` e una percentuale positiva (anche `0.4%`) sono l'apice, `sub` e una negativa il pedice, `0%`, `-0%`, vuoto, `33` e `big` nessuno dei due.
- **LibreOffice** dall'xlsx scrive `super 58%` e `sub 58%` in un `text:span`, non nello stile della Cell, e li perde in una Cell numerica; quelli nello stile di una Cell ods li ignora, anche nel file di Excel.

### Rich Text (`rich-text`, Excel 16.0.20625)

Generate il 2026-12-26 con `make-fixtures.ps1 -Only rich-text` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.9c); nel log, in `richText`, il font che Excel mostra per il primo e l'ultimo carattere di ogni Cell di `rich-text-written`. I test sono in `tests/rich_text.rs`.

- **Excel scrive** in ogni `<rPr>` tutto il font, tranne nel primo tratto, che non ha `<rPr>` quando ha il font della Cell. Formattare il primo tratto cambia il font della Cell; un testo formattato tutto uguale non ha tratti. Un tratto col colore automatico non ha `<color>`, anche in una Cell rossa.
- **Un `<r>` senza `<rPr>`**, o con `<rPr/>`, ha il font della Cell se viene prima di ogni tratto con un `<rPr>`; dopo ha il font Normal (`fonts[0]`, anche col suo colore).
- **In un `<rPr>` incompleto** il nome e la dimensione che mancano sono quelli del font Normal, il colore che manca è l'automatico (nero), il resto è assente: mai quelli della Cell.
- **Un tratto senza testo** (`<t></t>` o `<t/>`) fa rifiutare il file, salvo l'ultimo; un `<r>` senza `<t>` lo fa rifiutare ovunque, anche in fondo (nel log, in `emptyRun`; le fixture sono `rich-text-empty-run-middle` e `-end`, con `<t></t>`). Anche `<sz val="big"/>` lo fa rifiutare; `<sz val="0"/>`, `<b val="maybe"/>`, `<color theme="x"/>` e `<color rgb="zz"/>` no.
- **Ogni `<t>` si decodifica da solo**: `_x00` e `41_` in due tratti restano `_x0041_`.

### Larghezza di default dello Sheet (`default-width`, Excel 16.0.20625)

Generate il 2026-12-25 con `make-fixtures.ps1 -Only default-width` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3d); nel log i pixel che Excel mostra per le colonne A, B, C e l'ultima. I test sono in `tests/default_width.rs`.

- **xlsx**: `defaultColWidth` si converte come la `width` di `<col>` e vince su `baseColWidth`; `baseColWidth` da solo vale `n × 7 + 5` px in su a un multiplo di 8, da 1 a 254. Excel ignora un testo, `NaN`, `INF`, un numero fra spazi, e un `baseColWidth` 0, 255, negativo o decimale; con un `defaultColWidth` illeggibile conta `baseColWidth`. `defaultColWidth=""` vale 0. Un `defaultColWidth` negativo o da 256 in su, e un `sheetFormatPr` ripetuto o fuori posto, non si aprono.
- **xls**: `DxGCol` vince su `DefColWidth`, ovunque sia; di due record uguali vale l'ultimo; un `DefColWidth` dopo i `ColInfo` li annulla. `DefColWidth` 0 vale 8 px.
- **ods**: vale la larghezza dell'ultimo `table:table-column` se finisce alla 16.384ª colonna e ne copre almeno 8193 da solo.

### Elementi delle colonne (`column-elements`, Excel 16.0.20625)

Generate il 2026-12-30 con `make-fixtures.ps1 -Only column-elements` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8b).

- **Un `<col>` senza `width`** è una colonna nascosta, anche se ha uno Style o un raggruppamento (foglio `no width`); il Reader la dà null ([#905](https://github.com/zen-sol/cellstream/issues/905)).
- **`<cols>`**: vuoto, il file è rifiutato; due elementi, `<col>` fuori ordine e `<col>` sovrapposti si aprono.
- **Un'altra larghezza di default** (`StandardWidth`) arriva a ogni colonna senza `customWidth`, qualunque `width` abbia, e mostra quelle nascoste senza `customWidth`; Excel le riscrive con la `width` del default e senza `customWidth` se hanno uno Style, e toglie il `<col>` delle altre.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-30, senza fixture): `column-elements`, `normal-font-arial11`, `strict`, `recalc`, `columns` e `default-width-written` con colonne nascoste, riportate al default e allargate, e con un'altra larghezza di default. Si aprono tutti, e le colonne A–H hanno i pixel che il Reader dà, salvo quella senza `width` qui sopra.

### Unioni e valori coperti (`merge-values`, Excel 16.0.20625)

Generate il 2026-12-30 con `make-fixtures.ps1 -Only merge-values` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8c).

- **Unite a mano**, D1 e D2 perdono il valore di D2, e la loro somma passa da 3 a 1; **lasciato nel file** sotto l'unione, D2 si somma ancora (fogli `by hand` e `kept`).
- **Sciogliere** `B2:C2` scioglie `A1:B2` e `C1:D2`, che la toccano, e lascia `F1:G2` (foglio `unmerge`).
- **`<mergeCells>`**: senza `count`, o con un `count` sbagliato, si apre; vuoto, con due unioni sovrapposte, o con un `<mergeCell>` di una sola Cell dentro un'altra unione, il file è rifiutato; da solo, quello di una sola Cell si apre.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-30, senza fixture): `merge-values`, `merged`, `strict`, `recalc`, `parts`, `table`, `columns` e `page-orientation` con unioni nuove, e nei primi due anche sciolte. Si aprono tutti, con le unioni attese nelle Cell guardate.

### Righe e colonne inserite e cancellate (`insert-cells`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only insert-cells` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9b).

- **Una riga o una colonna nuova prende** da quella prima gli Style delle Cell, lo Style della riga (`s`, `customFormat`) o della colonna, l'altezza data a mano (`customHeight`), la larghezza e il livello di raggruppamento; **non prende** `hidden`, `collapsed` né un'altezza automatica. Dopo una colonna nascosta con larghezza 0 ha quella di default.
- **I bordi** si copiano solo se li hanno tutte e due le Cell vicine: `E2` coi bordi su tutti i lati dà una Cell nuova con un altro formato, senza bordi. L'`Editor` copia lo Style intero (§9.6).
- **Alla fine della griglia** (`insertCells` nel log) Excel rifiuta un Value o uno Style in una Cell dell'ultima riga o colonna, e lo Style di tutta l'ultima colonna; perde senza avviso Style, altezza e stato nascosto dell'ultima riga, larghezza e stato nascosto dell'ultima colonna; un Value svuotato non conta.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): le 58 fixture senza Formule, unioni o altro che ancora si rifiuta, con righe e colonne inserite e cancellate in ogni Sheet. Se ne aprono 52, senza riparazione; le altre 6 (`default-width-ods`, `default-width-xls`, `indent-ods`, `rich-text-empty-run-middle`, `script-ods`, `sheet-names`) non si aprono in quella prova nemmeno com'erano.

### Riferimenti dopo righe e colonne inserite e cancellate (`move-formulas`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-formulas` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9c).

- **Un intervallo** si allarga se la riga nuova sta fra la prima e l'ultima, non subito dopo l'ultima; righe e colonne intere restano intere; `A1048573:A1048576` si ferma alla fine della griglia, e una Cell che ne esce dà `#REF!`.
- **Nei nomi definiti** si spostano solo le parti assolute: `data!A5` resta, in `data!$A5` si sposta solo la colonna. Di una lista, anche dell'area e dei titoli di stampa, la parte cancellata diventa `#REF!`.
- **Un riferimento 3D** (`data:end!A5`) non si sposta mai, nemmeno inserendo la riga in tutti i fogli.
- **Resta** il testo di `INDIRECT("data!A5")`.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): `move-formulas` con righe, colonne e Formule nuove, Formule condivise senza più la prima Cell o divise da righe nuove, un nome e una parte dell'area di stampa cancellati. Si aprono tutti, e le Formule danno i valori attesi.

### Convalide e formattazioni dopo righe e colonne inserite e cancellate (`move-applied`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-applied` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9c2). Convalide e formattazioni si comportano allo stesso modo.

- **L'intervallo** si allarga anche a una riga inserita subito dopo la sua ultima, a differenza di un intervallo citato in una Formula; una colonna intera resta intera; se tutte le sue Cell si cancellano la regola se ne va.
- **La Formula** vale per la prima riga e la prima colonna di tutti gli intervalli insieme: con `sqref="C5 A7"` parte da `A5`, che non è di nessuno dei due (provato con un file scritto a mano, senza fixture).
- **Se i riferimenti relativi non si spostano allo stesso modo** Excel divide la regola: `E2>0` su `E3:E6`, inserita una riga prima della 3, dà `E2>0` su `E4` ed `E4>0` su `E5:E7`. Chi perde il riferimento ha `#REF!` nella sua parte. Una formattazione divisa ha priorità nuove, e in `extLst` lo stesso `id`.
- **Excel non è sempre preciso**: non divide se il riferimento relativo è a un altro foglio (`data!A3>0`, con una riga inserita in `data`), né `A5>0` su `E3:E6` con una riga inserita prima della 7; `A1>0` su tutta la colonna, con una riga inserita prima della 1, diventa `A2>0`; `B$3>0` su `C3:F6`, con una colonna inserita prima della E, cita in `G` la colonna nuova. Alcune Cell citano poi altre Cell, senza avviso.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): i 34 xlsx del corpus e delle fixture con convalide o formattazioni che l'`Editor` accetta, con righe e colonne inserite in ogni foglio, si aprono tutti; `move-applied` così modificata, con le regole divise e la stessa priorità, risalvata da Excel ha le stesse regole.

### Sparkline e link dopo righe e colonne inserite e cancellate (`move-links`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-links` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9c3). I test sono in `tests/editor_links.rs`.

- **Una sparkline** segue la sua Cell, e i suoi dati e le date del gruppo si spostano come in una Formula; con la Cell se ne va lei, e con l'ultima il gruppo e l'`ext`. Se i dati si cancellano tutti resta, senza `xm:f`; se si cancellano le date, il gruppo perde l'asse delle date (provato con un file scritto a mano, senza fixture).
- **Una riga inserita subito dopo una sparkline**, anche fra due, ne riceve una copia, coi dati una riga più in là, e così una colonna. Con i dati di un altro foglio (`data!A4:D4`) la copia e quella dopo mostrano le stesse Cell. L'`Editor` non la copia (§9.6).
- **Un link** si allarga a una riga inserita dentro il suo intervallo, non subito dopo, a differenza di una convalida; si riduce, e se ne va con le sue Cell, insieme a `hyperlinks` e alla relazione di un link esterno. Un link nell'ultima riga, con la Cell vuota, se ne va se una riga lo spinge fuori (provato con un file scritto a mano).
- **Il posto a cui porta** non cambia mai. Excel segue `A5` (nel foglio del link), `data!5:5`, `data!R5C1`, `data!A5:data!B6` e un nome definito; non una lista (`data!A5,data!B7`).
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): i 19 xlsx del corpus e delle fixture con sparkline o link che l'`Editor` accetta, con righe e colonne inserite in ogni foglio o cancellate (17), si aprono tutti, anche con un file di relazioni rimasto vuoto.

### Unioni, matrici e tabelle dati dopo righe e colonne inserite e cancellate (`move-blocks`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-blocks` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9d). I test sono in `tests/editor_blocks.rs`.

- **Un'unione** si allarga a una riga inserita dentro, non subito dopo, e si riduce; ridotta a una Cell non c'è più. Se si cancella la sua prima Cell il Value si perde senza avviso. Excel rifiuta di inserire se un'unione, anche vuota, arriva all'ultima riga, anche se è di colonne intere.
- **Una matrice classica** rifiuta una riga inserita fra le sue o cancellata in parte; intera si cancella.
- **Una matrice dinamica** accetta tutto: l'intervallo si allarga e si riduce come i suoi riferimenti; con la riga della sua Formula se ne va tutta.
- **Una tabella dati** rifiuta come una matrice classica, contando anche la riga sopra e la colonna a sinistra, anche a un solo input: non si inserisce fra quelle e i risultati, né si cancellano da sole. I risultati si cancellano interi, con o senza. Se si cancella una Cell di input, Excel scrive `del1` o `del2` e lascia `r1` o `r2` com'era (provato con un file scritto a mano, senza fixture).
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): dei 130 xlsx del corpus e delle fixture con unioni, matrici o tabelle dati che l'`Editor` accetta con righe e colonne inserite in ogni foglio, e dei 109 con una riga cancellata, si aprono tutti tranne due, che Excel non apre nemmeno in originale.

### Pivot dopo righe e colonne inserite e cancellate (`move-pivots`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-pivots` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9d2). I test sono in `tests/editor_pivots.rs`.

- **Una pivot** rifiuta una riga o una colonna inserita o cancellata fra le sue, contando i filtri, la riga vuota sotto di loro e le colonne fino all'ultimo filtro, anche se è più a destra del corpo. Cancellata intera, filtri compresi, se ne va con le sue parti; il solo corpo o i soli filtri no.
- **La sorgente** si sposta come un riferimento, anche con più pivot sulla stessa cache e con più intervalli. Può perdere l'intestazione, una colonna usata o tutte le righe di dati: in quest'ultimo caso la pivot non si aggiorna più. Se si cancella tutta, `ref` resta com'era, sulle Cell che hanno preso il suo posto; un nome definito diventa `#REF!`.
- **Una sorgente di più intervalli**, salvata con `RemovePersonalInformation`, ha in ogni `rangeSet` un `r:id` al percorso del file stesso: Excel la segue finché il file sta lì, e in una copia altrove la crede di un altro file, e non la sposta. Senza `RemovePersonalInformation` il link non c'è. Per questo la fixture non ha intervalli multipli, che sono solo nel log.
- **`pivotSelection`**, la selezione di una pivot in `sheetView`, sparisce quando la pivot si sposta.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): i 3 xlsx del corpus con una pivot che l'`Editor` accetta e altri 10 fatti per la prova, con righe e colonne inserite in ogni foglio o con la prima riga cancellata (12), si aprono tutti, con ogni pivot al suo posto, e si aggiornano; due del corpus, aggiornati, perdono la pivot, e così gli originali.

### Tabelle dopo righe e colonne inserite e cancellate (`move-tables`, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only move-tables` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9e). I test sono in `tests/editor_tables.rs`.

- **Righe**: inserita sulla prima della tabella la sposta, dentro o subito prima dei totali la allarga, subito dopo l'ultima no. L'intestazione si cancella solo con tutta la tabella.
- **Tutte le righe di dati cancellate**: ne resta una, svuotata nelle sole colonne della tabella, con `insertRow="1"`, e le righe sotto salgono di una in meno; i riferimenti a `D5:D9` diventano `D5:D5`. Cancellata di nuovo, Excel rifiuta; inserendo lì, la tabella resta di una riga.
- **Riga dei totali cancellata**: se ne vanno `totalsRowCount`, `totalsRowFunction`, `totalsRowLabel` e `totalsRowFormula`. Una riga inserita subito prima allarga anche `D5:D9` nelle Formule dei totali; l'`Editor` no, come per ogni intervallo.
- **Due tabelle affiancate**: Excel rifiuta una modifica che ne tocca due, se ne divide almeno una; se le sposta o le cancella intere no.
- **Tabella cancellata intera**: le Formule che la citano diventano `#REF!`; una pivot tiene il nome.
- **Colonne** (12.9e2): Excel dà a una colonna nuova il nome di quella a sinistra come se la trascinasse (`h1` dà `h12`, poi `h13`), o `Colonna1` nella lingua dell'interfaccia se quel nome non finisce con un numero o la tabella non ha intestazione; `id` è il più alto più uno, e il nome si scrive anche nella Cell. `Tab[[h1]:[h3]]` resta se si cancella `h2`, e diventa `#REF!` se si cancella un estremo.
- **File scritti dall'`Editor`**, aperti da COM (2027-01-01, senza fixture): dei 201 fatti da 87 xlsx del corpus e delle fixture con tabelle, con righe e colonne inserite, una riga cancellata o quasi tutte, se ne aprono 185, ognuno con ogni tabella dove dice il file; gli altri 16 vengono da 5 file che Excel non apre nemmeno in originale.

### Colonne inserite e cancellate nelle tabelle (`move-table-columns`, Excel 16.0.20625)

Generate il 2027-01-01 con `make-fixtures.ps1 -Only move-table-columns` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9e2). I test sono in `tests/editor_tables.rs`; altri casi in `generation-log-move-tables.json`.

- **I nomi nuovi** seguono la colonna a sinistra (`h2` dà `h22`) o la lingua dell'interfaccia (`key` dà `Colonna1`); il test li cambia in quelli dell'`Editor`. Gli `id` sono gli stessi, e uno cancellato non si riusa.
- **Filtri e ordinamento** (`colId`, `sortCondition`) seguono la colonna e se ne vanno con lei. Le righe nascoste solo dal filtro cancellato tornano visibili, quelle nascoste da un altro no.
- **Tabelle legate a un XML**: senza `uniqueName` in ogni `tableColumn`, o con `tableType="xml"` e nessuna colonna legata, Excel rifiuta il file.
- **File scritti dall'`Editor`**, aperti da COM (2027-01-01, senza fixture): dei 414 fatti dagli xlsx del corpus e delle fixture con tabelle, con colonne inserite, cancellate e tutte e due con una riga, se ne aprono 393, ognuno con le tabelle e i nomi delle colonne che dice il file; gli altri 21 vengono da 5 file che Excel non apre nemmeno in originale.

### Disegni e grafici con righe e colonne spostate (`move-drawings`, Excel 16.0.20625)

Generate il 2027-01-01 con `make-fixtures.ps1 -Only move-drawings` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.9f). I test sono in `tests/editor_drawings.rs`.

- **`twoCell`**: un lato in righe cancellate va al posto della prima, con scarto 0; un `to` con scarto 0 dove si inseriscono righe resta, salvo che ci sia anche `from`. Una forma tutta in righe cancellate se ne va, col suo grafico; una linea senza altezza proprio sul bordo resta.
- **`oneCell`**: si sposta con `from`, e `to` si ritrova dalle altezze e dalle larghezze, in pixel interi (9.525 EMU). Con tutte le sue Cell cancellate resta. **`absolute`**: gli angoli si ritrovano allo stesso modo, da ferma.
- **Serie e testo di una forma** rimasti senza Cell diventano `#REF!`.
- **Fine della griglia** (`ends` in `generation-log-move-drawings.json`): Excel rifiuta di spingere fuori una forma; con `absolute` a volte rifiuta e a volte no, e l'`Editor` la lascia dov'è.
- **Punti di un grafico** (`c:dPt`, `c:dLbl`, provati senza fixture): col grafico nello stesso foglio dei dati `c:idx` segue le righe; con il grafico in un altro foglio no.
- **File scritti dall'`Editor`**, aperti da COM (2027-01-01, senza fixture): dei 1.207 fatti dai 278 fogli con disegni di 204 xlsx del corpus e delle fixture, con sette modifiche ognuno, se ne aprono 1.180, con le forme dove dice il file o dove Excel le mette anche nell'originale; gli altri 27 vengono da file che Excel non apre nemmeno in originale.

### Sheet rinominati (`rename-sheets`, Excel 16.0.20625)

Generate il 2026-12-30 con `make-fixtures.ps1 -Only rename-sheets` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8f).

- **Cambia** ogni Formula, anche in grafici, sparkline, convalide, forme e controlli, la sorgente della pivot e i titoli di `app.xml`. Dopo `:` Excel mette il nome fra virgolette anche se non servono (`SUM(Data!B2:'Data'!B4)`).
- **Resta al nome vecchio** il testo di `INDIRECT("data!B2")`, che dà `#RIF!`, e i link interni di una Cell e di una forma.
- **`c:pivotSource`** ha il nome senza virgolette e con l'apostrofo non raddoppiato: `[file.xlsx]it's!pivot`.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-30, senza fixture): 18 fixture con ogni Sheet rinominato (tra cui `rename-sheets`, `unread-contents`, `external-links`, `strict`, `function-names`, `macro.xlsm`) si aprono senza riparazione, coi grafici collegati, le pivot che si aggiornano e il progetto VBA; dopo il ricalcolo gli errori in più sono solo quelli di `INDIRECT` col nome nel testo. `sheet-names` non si apre in quella prova nemmeno com'era, e chiudendo `sheet-kinds.xlsm` Excel si interrompe anche con l'originale.

### Sheet rinominati in xls (`rename-sheets` xls, Excel 16.0.20625)

Generate il 2026-12-31 con `make-fixtures.ps1 -Only rename-sheets-xls` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8t).

- **Cambiano** `BoundSheet8`, le sorgenti (`DConRef`, `DConName`, `DConBin`, `DConn`), `SXViewLink` e i titoli di `DocumentSummaryInformation`, dove un nome con spazi ha le virgolette (`'Dati 2027'!Area_stampa`). `DConn` e `SXViewLink` hanno il nome senza virgolette.
- **Resta al nome vecchio** ogni link interno, di una Cell e di una forma.
- **Una pivot su un nome dello Sheet** (`DConName`) non si aggiorna se il record tiene il nome vecchio.
- **Il link di una forma** si legge da `pihlShape`, non dalla copia nel `metroBlob`; un `metroBlob` ricompresso Excel lo scarta, coi suoi stili.
- **L'hash di `_PID_HLINKS`** non conta l'ultimo carattere di una stringa di lunghezza dispari, contro la lettera di [MS-OSHARED] 2.4.1.
- **Disegni oltre gli 8.224 byte**: Excel mette tutto il resto in `Continue`, anche dopo `Obj`, l'`EOF` di un grafico e il testo di un `TxO`. Letti così, tornano 41 dei 43 disegni del corpus fatti in questo modo; gli altri due sono rotti apposta.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-31, senza fixture): `rename-sheets` con le rinomine di Excel e con due nomi scambiati, uno Sheet e una riga in più, e cinque file del corpus. Si aprono senza errori, coi link di Cell e forme al nome nuovo, le pivot che si aggiornano e i grafici collegati.

### Sheet tolti (`remove-sheets`, Excel 16.0.20625)

Generate il 2026-12-30 con `make-fixtures.ps1 -Only remove-sheets` ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.8g).

- **Un intervallo 3D si riduce**, anche in un nome: `SUM(uno:tre!A1)` diventa `SUM(uno:due!A1)`, `SUM(due:tre!A1)` diventa `SUM(due!A1)`, `SUM(tre:quattro!A1)` diventa `SUM(quattro!A1)`.
- **Il nome che cita solo `tre`** resta, a `#REF!$A$1`; se ne vanno quelli che `tre` ha per sé, area di stampa compresa. L'`Editor` toglie anche il primo (§9.6, E4).
- **`INDIRECT("tre!A1")`** dà `#RIF!`, e il link interno resta. Excel apre poi il file sullo Sheet accanto, `quattro`; l'`Editor` sul primo visibile.
- **File con macro e struttura protetta** (senza fixture): `macro.xlsm` con altri due Sheet, che nel file non hanno un modulo. Tolto il primo si apre, ma il suo modulo resta nel progetto senza Sheet; con uno Sheet in più o rinominato si apre, e ogni Sheet ha un modulo. Un Workbook con la struttura protetta si apre dopo ognuna di queste modifiche, ed è ancora protetto.
- **File scritti dall'`Editor`**, aperti da COM (2026-12-30, senza fixture): 47 file (`remove-sheets` senza uno Sheet per volta, `rename-sheets` senza uno o più, e altre fixture senza il primo Sheet): 43 si aprono e si risalvano senza riparazione; `default-width-ods`, `default-width-xls`, `ods-probes` e `sheet-names` Excel li rifiuta anche com'erano. Dopo il ricalcolo `remove-sheets` senza `tre` dà gli stessi risultati di `remove-sheets-excel`; senza `cinque` e senza `grafico` la pivot si aggiorna e il grafico resta collegato.

In xls (`make-fixtures.ps1 -Only remove-sheets-xls`, 2026-12-31) Excel fa lo stesso di xlsx: stesse Formule, stessi nomi, `quattro` attivo. Il test è `the_formulas_are_those_that_excel_leaves` in `tests/editor_xls_remove.rs`.

### Font Normal (`normal-font`, Excel 16.0.20625)

Generate il 2026-12-25 con `make-fixtures.ps1 -Only normal-font` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.3c); nel log i pixel che Excel mostra e l'altezza delle righe. I test sono in `tests/normal_font.rs`.

- **Cifre** larghe 7 px con Calibri 11, Aptos Narrow 11 e Arial 10, 8 px con Calibri 12, Aptos Narrow 12, Arial 11 e Verdana 10, 14 px con Calibri 20. Con 8 px il padding resta 5: 10 caratteri sono 85 px (`width` 10,625), 255 sono 2045 px, il default è 72 px (8,38).
- **Quale font conta**: in xlsx `fonts[0]`, in xls il primo record Font, anche se lo stile Normal, `cellXfs[0]`, l'XF 0 o l'XF 15 ne nominano un altro; in ods lo stile "Default", poi `style:default-style`. Il nome vale in ogni combinazione di maiuscole. Senza `sz` Excel prende una dimensione sua.
- **Righe vuote**: con `<sheetFormatPr defaultRowHeight="15"/>` Excel prende l'altezza dal font (12,75 punti con Verdana 10); senza l'elemento restano a 15.

### Proprietà personalizzate (`custom-properties`, Excel 16.0.20625)

Generate il 2026-12-24 con `make-fixtures.ps1 -Only custom-properties` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.4a). Il test è `tests/custom_properties.rs`.

- **Tipi** in xlsx: Excel legge solo `lpwstr`, `lpstr`, `i4`, `r8`, `bool` e `filetime`; una proprietà di un altro tipo (`i8`, `int`, `decimal`, `date`, `bstr`, `empty`, un vettore) non c'è, senza riparazione. In ods `float`, `boolean`, `date`, `string` e nessun tipo; `time` e `percentage` non ci sono.
- **Valori illeggibili**: in xlsx Excel non apre il file (`i4` con `abc`, vuoto o oltre 32 bit, `bool` con `TRUE`, una data che non lo è o prima del 1601); in ods la proprietà non c'è. `NaN` e `INF` si leggono come tali. Una data senza fuso è in UTC, una senza ora è a mezzanotte UTC.
- **Nomi**: due uguali senza badare alle maiuscole, uno vuoto, un `pid` ripetuto, assente o minore di 2: Excel non apre l'xlsx. In ods resta il primo dei due uguali, e quella senza nome non c'è. Un nome oltre 255 caratteri si tronca a 255; un testo di 40.000 passa.
- **`_xHHHH_`** nei testi, non nei nomi, è il carattere: in xlsx, ma anche in ods, dove Excel scrive un ritorno a capo come `_x000d_` e LibreOffice mostra l'escape com'è.
- **`vt:i4`**: salvando in ods Excel la perde, una `vt:r8` no.
- **I file di cellstream** si aprono nei tre formati, coi valori scritti; in ods il testo `a_x0041_b` si legge `aAb`. LibreOffice li legge tutti giusti, tranne la data in xls, che sposta del fuso.

### Proprietà di Office (`office-properties`, Excel 16.0.20625)

Generate il 2026-12-25 con `make-fixtures.ps1 -Only office-properties` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.4b). Il test è `office_properties_of_excel_are_read` in `tests/custom_properties.rs`.

- **Dove le scrive**: xlsx `cp:category` e `cp:contentStatus` in `core.xml`, dopo le date, `Manager` e `Company` in `app.xml`; xls la prima sezione di `DocumentSummaryInformation`, identificatori 0x02, 0x0E, 0x0F e 0x1B, con CodePage 1252 o 65001 se il testo lo richiede; in ods le perde. Senza valore scrive `Manager` e `Company` vuoti.
- **`app.xml` in lettura**: legge anche la parte coi soli `Manager` e `Company`, in ogni ordine e con un prefisso; non apre il file se l'XML è rotto, se la radice è un'altra o se `Company` c'è due volte. Un `_xHHHH_` è il carattere, qui e in `core.xml`.
- **I file di cellstream** si aprono nei tre formati; in ods le quattro sono proprietà personalizzate.

### Riquadri bloccati (`frozen-panes`, Excel 16.0.20625)

Generate il 2026-12-27 con `make-fixtures.ps1 -Only frozen-panes` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R25).

- Bloccati senza dividere prima la finestra, Excel salva `state="frozen"`; uno Sheet già scorso alla riga 5 e bloccato di 2 righe ha `ySplit="2"` e `topLeftCell="A7"`. L'ods non ha `settings.xml`.
- Rifiuta il file: un blocco senza `topLeftCell` né `activePane`, `ySplit` negativo o 1048576. 1048575 si apre.
- `ySplit="1.5"` vale 1, `frozenSplit` resta tale, uno `state` sconosciuto diventa un riquadro diviso, 0 e 0 non ha righe né colonne.
- xls: `fFrozenNoSplit` 0 è `frozenSplit`; Excel tiene un `x` di 255 e anche di 256, che cellstream legge 0 (§9.2).

### Orientamento di stampa (`page-orientation`, Excel 16.0.20625)

Generate il 2026-12-27 con `make-fixtures.ps1 -Only page-orientation` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R26).

- Uno Sheet mai impostato non ha `pageSetup` nell'xlsx, e nell'ods il suo `style:page-layout` non ha `style:print-orientation`: si legge "non detto", anche nell'xls. Gli altri hanno `paperSize="9"` e l'orientamento.

### Verdetti sui Number Format (`number-format-verdicts`, Excel 16.0.20625)

Generati il 2026-12-27 con `make-fixtures.ps1 -Only number-format-verdicts` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R27). Il valore è 45351,545… (29/02/2024 13:05) e Excel è in italiano.

- Ogni formato che l'xlsx rifiuta (il file intero non si apre), l'xls lo apre e lo toglie: `General`.
- `gg/mm/aaaa` e gli altri codici italiani si aprono ma mostrano `/02/giovedì`; `0 \u{1}` si apre.
- `[DBNum1]`…`[DBNum3]` mostrano le cifre orientali solo con un LCID giapponese, coreano o cinese; `[DBNum10]` si apre come `[DBNum1]`.

### xlsx Strict (`strict`, Excel 16.0.20625)

Provato il 2026-12-25 ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.6a).

- **Bordi**: `start` ed `end` al posto di `left` e `right`.
- **Date**: un seriale non negativo con un formato data o ora è `t="d"`, uno negativo resta un numero. Una data intera è `2026-12-24`, anche col formato `yyyy-mm-dd hh:mm:ss`; con un'ora `2026-12-24T10:30:00.000`, fino a 16 cifre di frazione; un seriale fra 0 e 1 è un'ora sola, `06:00:00.000`.
- **Base 1900**: il giorno 0 è il 1899-12-30, senza il 29/02/1900 finto. Il seriale 1 è scritto e mostrato `1899-12-31`, il 60 `1900-02-28`, dal 61 è come in Transitional. Vale anche per un seriale scritto come numero in un file Strict. La mezzanotte `0:00` è `1899-12-30`.
- **Durate** (`[h]:mm:ss`): `PT36H0M0.000S`; Excel legge anche `P1DT2H`, e non apre il file con una durata negativa. Nel Date System 1904 ci aggiunge 1.462 giorni e le rilegge così: un difetto di Excel.
- **In un xlsx Transitional** Excel legge `t="d"` con la base solita (`1900-01-01` è 1, `1900-02-29` è 60), `PT…` compreso; una data prima del 1900 è `#VALUE!`.
- **LibreOffice** (26.8.3.1) legge le date allo stesso modo, e come testo una durata `PT…` e un'ora sola (`06:00:00.000`).

### Editing (`editing/`, Excel 16.0.20625 e LibreOffice 26.8.3.1)

Provato il 2026-12-28 ([#889](https://github.com/zen-sol/cellstream/issues/889) 12.0b) con `make-fixtures.ps1 -Only editing`. LibreOffice è headless con un profilo nuovo, cioè con le impostazioni di default. "Modificato come l'Editor" vuol dire come in §9.6: nessun Cached Result, `fullCalcOnLoad="1"`, senza `calcChain`.

**Calcolo manuale** (`manual.xlsx`, `.xls`, `.ods`; pre-volo [12.0c](https://github.com/zen-sol/cellstream/issues/889), scritti da `editing_probes.py`): `recalc` modificato come l'Editor (in xls con `RecalcId` a 0) e con il calcolo manuale. Excel non ricalcola all'apertura con nessun attributo (xlsx vuota, xls vecchio); LibreOffice mostra 0 in xlsx e ods e ricalcola in xls. `m3-auto.xlsx`, con `calcMode="auto"` esplicito e `fullCalcOnLoad`, ricalcola. `norecalcid.xls` (12.6f) è `recalc-excel-stale.xls` senza il record `RecalcId`: Excel e LibreOffice ricalcolano già.

**Ciò che l'Editor non deve lasciare** (`arr-left`, `arr-removed`, `tot-value`, stesso pre-volo): le altre Cell delle matrici coi risultati vecchi o tolte, e un Value cambiato in una tabella con la riga dei totali lasciando `calcChain`.

**Colonna e riga formattate** (`columns`, xlsx, ods, xls): colonna B rossa in formato `0.00`, riga 3 verde, `A1` = 1. In xlsx `<col style>` e `<row s customFormat="1">`: una Cell nuova prende lo Style della riga, se la riga ne ha uno, altrimenti quello della colonna (spec §9.6).

**Ricalcolo** (`recalc*`): `A1` = 1234567,0078125 e `B1` = `=A1*2`, salvati da Excel (`excel`) e da LibreOffice (`lo`) e poi con `A1` cambiata in 5234567,0078125. Il valore di `B1` che si vede:

| Caso | File | Excel | LibreOffice |
|---|---|---|---|
| risultato vecchio lasciato (`stale`) | xlsx di Excel | vecchio | vecchio |
| | xlsx di LibreOffice | nuovo | vecchio |
| | ods di Excel | nuovo | vecchio |
| | ods di LibreOffice | nuovo | nuovo |
| | xls di Excel | vecchio | nuovo |
| | xls di LibreOffice | nuovo | nuovo |
| `fullCalcOnLoad` e risultato vecchio (`full`) | xlsx | nuovo | vecchio |
| `calcPr` tolto, risultato vecchio (`nocalcpr`) | xlsx di Excel | nuovo | vecchio |
| senza risultato (`novalue`) | xlsx, ods | nuovo | nuovo |
| modificato come l'Editor (`edited`) | xlsx | nuovo | nuovo |
| `RecalcId` a 0 (`recalc0`) | xls | nuovo | nuovo |

- Solo senza risultato (xlsx, ods) e con `RecalcId` a 0 (xls) ricalcolano entrambi, qualunque programma abbia salvato il file: è la regola di §9.6.
- In ods, togliendo il risultato va tolto anche `office:value-type`: il Reader di cellstream rifiuta una Cell con `office:value-type="float"` senza `office:value`.
- **Visualizzazione protetta** di Excel (`ProtectedViewWindows.Open` da COM): una Formula senza risultato è vuota, anche con `fullCalcOnLoad` (`editingProtectedView` nel log); col risultato, lo mostra.

**Tabelle** (`table*`): l'intestazione cambiata solo nella Cell (`table-header`) fa rifiutare il file a Excel; LibreOffice lo apre. `ref` allargato di una riga, con `autoFilter` allargato (`grow`), lasciato com'era (`grow-old-filter`) o tolto (`grow-no-filter`), si apre ed Excel vede la tabella allargata. Con la riga dei totali, `ref` allargato sotto di lei (`totals-grow`) si apre senza errori: la tabella è `A1:B4` e la riga dei totali resta `B3`.

**Riga dei totali** (`t0`–`t7`, da `table-totals.xlsx`; pre-volo 12.0c): `t0-control` non cambia niente; nella Cell dell'etichetta un altro testo (`t1-label-x`) o un numero (`t3-label-number`) fa rifiutare il file a Excel, vuota (`t2-label-empty`) no, e lo stesso testo nuovo nella Cell e in `totalsRowLabel` si apre (`t7-label-x-both`); nella Cell del totale un testo (`t4-func-text`) o niente (`t5-func-empty`) si apre, un'altra Formula (`t6-func-other`) no. Senza `totalsRowLabel` e `totalsRowFunction` la Cell prende un testo o niente; un numero, un booleano, un errore o una Formula fanno rifiutare il file (12.3e).

**Tabelle in ods** (`table.ods`, `table-totals.ods`, `table-libreoffice.ods`, `table-totals-libreoffice.ods`, `ods-header.ods`; pre-volo 12.0c, copiate in 12.5e): `table.xlsx` e `table-totals.xlsx` salvate come ods da Excel, e risalvate da LibreOffice. La tabella è un `table:database-range` con un nome. Excel lo ferma sopra la riga dei totali (`A1:B2`); LibreOffice la comprende (`A1:B3`) e scrive `calcext:contains-footer`. `ods-header` è `table.ods` con l'intestazione cambiata solo nella Cell: Excel la apre.

**Tabelle in xls** (`table.xls`, `x1-header.xls`; pre-volo 12.0c, copiate in 12.6g): `table.xlsx` salvata come xls da Excel, e la stessa con un'intestazione cambiata nei byte (`.ralph/preflight12/patch2.py`, `Totale` → `Sommas`), per la decisione D26: in xls le Cell di una tabella sono Cell normali.

**Tabella con la sola intestazione** (`ins-kept`, `ins-removed`): con `insertRow="1"`, riempita la riga, Excel apre il file con l'attributo e senza. Un `ref` allargato sopra un'unione fa rifiutare il file (12.3e).

**Matrici nuove** (12.3f, 2026-12-29, Excel 16.0, senza fixture: file scritti dall'`Editor`, aperti da COM con `DisplayAlerts` a falso). Da `arrays`, `table`, `strict` e `recalc`, con matrici classiche e dinamiche nuove, anche in una riga aggiunta: Excel li apre, riempie ogni intervallo, anche dove le altre Cell mancano, ed espande le dinamiche. In `xl/metadata.xml`, `<metadataTypes>` senza `count` fa rifiutare il file, anche in `arrays` com'è salvato da Excel; con `count` si apre `rich-errors` a cui si è tolto e poi aggiunto il blocco delle dinamiche, anche con un prefisso, e i suoi Error Value restano.

**Sheet nuovi** (12.8e, 2026-12-30, Excel 16.0, senza fixture: file aperti da COM con `DisplayAlerts` a falso). Un `<sheet>` che ridichiara `xmlns:r` si apre. Con `activeTab` su uno Sheet e `tabSelected="1"` su un altro, Excel li apre selezionati in gruppo; con due `workbookView` decide la prima, e la seconda finestra tiene il suo. Le fixture xlsx e xlsm di questa cartella, con due Sheet aggiunti dall'`Editor` e il primo attivo, si aprono senza log di riparazione, con quello solo selezionato, larghezze, orientamento, Value e una Formula fra i due ricalcolata; senza `active`, `active-sheet/` si apre dove si apriva. Ne restano fuori quelle cifrate e sette che Excel rifiuta da COM anche senza modifiche (`default-width-ods`, `default-width-xls`, `indent-ods`, `ods-probes`, `rich-text-empty-run-middle`, `script-ods`, `sheet-names`).

**Voci vuote** (`sst-empty`): con due voci della Shared Strings Table senza testo e senza Cell (`<si><t></t></si>` e `<si/>`), come le lascia l'Editor, Excel apre il file senza log di riparazione (provato nel pre-volo 12.0c, con LibreOffice).

**Matrici e tabella dati** (`arrays*`): `C1:C3` classica, `E1:E3` dinamica e `H2:H4` tabella dati su `J1`. Con la prima Cell di una sostituita da un Value e le altre svuotate (file modificato come l'Editor) Excel e LibreOffice aprono, mostrano il Value e lasciano le altre vuote, senza log di riparazione.

**Workbook esterno che non c'è** (`external*`): `=[other.xlsx]Foglio1!$A$1+1`, con la sorgente cancellata. Excel e LibreOffice mostrano 8 con il Cached Result, senza (`novalue`) e modificato come l'Editor (`full`): il valore di `other.xlsx` sta nella parte `externalLink`.

**Strict** (`strict-changed`): modificato come l'Editor, ricalcolano entrambi.

**Parti da copiare** (`parts.xlsx`): un commento, una convalida, un formato condizionale, un grafico e una pivot. Per le macro c'è già `macro.xlsm`.

**Pivot con una Cell cambiata** (`pivot-cell.xlsx`, `parts.xlsx` modificato con uno script): Excel la apre e il totale resta vecchio; per questo l'Editor rifiuta le Cell di una pivot (§9.6).

**Estensioni diverse dal contenuto**: Excel rifiuta `macro-as.xlsx` (`../macro.xlsm` rinominato), `plain-as.xlsm` e `plain-as-template.xltx` (`recalc.xlsx` rinominato) e `template-as.xlsx` (`recalc.xlsx` col content type di un modello), dicendo che l'estensione non corrisponde al formato; apre `plain-as.dat` (provato nel pre-volo [12.0c](https://github.com/zen-sol/cellstream/issues/889), 2026-12-28, gli stessi programmi). È la regola di §9.6 sull'estensione.

## Checklist di apertura dell'output di cellstream

**Con uno script** ([#50](https://github.com/zen-sol/cellstream/issues/50)): `powershell -ExecutionPolicy Bypass -File scripts/excel.ps1`, con Excel chiuso, riscrive i file delle tre checklist (xls, xlsx, ods), li apre in Excel, dice quali rifiuta o ripara e confronta Value e Formule, dopo un ricalcolo completo, con ciò che legge cellstream. Con dei percorsi apre quei file o quelle cartelle. Si lancia prima di ogni rilascio (spec §13), dura circa 20 secondi ed esce con 1 se un file non si apre pulito o una Cell è diversa; le differenze già spiegate in questo README stanno in `scripts/excel-known.txt`, i file che Excel deve rifiutare in `$broken`. Style, larghezze, celle unite, Document Properties e Verifica compatibilità non li controlla: restano le voci a mano qui sotto, quando un Writer cambia lì.

Via COM, con `DisplayAlerts` spento, `Workbooks.Open` dà un errore per un file da riparare; con `CorruptLoad` 1 lo ripara, e se fallisce ancora il file è rifiutato. Gli argomenti si passano per nome: tutti per posizione, le prime chiamate falliscono a caso (16.0.20625).

Si esegue in Excel desktop **durante l'implementazione**, appena un writer produce il formato. Prima di aprire i file: schermo al 100%, poi disconnettersi e rientrare (Excel misura le larghezze ai DPI della sessione). Nell'ordine di implementazione, le parti rischiose vengono prima: il writer CFB con `SummaryInformation` in CodePage 65001, poi le larghezze in xlsx e xls.

Per ogni file scritto da cellstream, uno per caratteristica più i casi limite di xls:

- [ ] Si apre **senza** dialogo di riparazione o di file danneggiato.
- [ ] Value e tipi uguali all'atteso (String, Number, Bool, Error Value, date nei due Date System).
- [ ] Style uguali all'atteso; in xls i colori sono quelli esatti della palette personalizzata.
- [ ] Larghezze in pixel uguali a quelle delle fixture `column-widths-*` per la stessa larghezza in caratteri.
- [ ] Celle unite al loro posto.
- [ ] Le Formule si mostrano come previsto e, ricalcolate (Ctrl+Alt+F9), danno il Cached Result scritto.
- [ ] Document Properties leggibili in File > Informazioni; per l'xls anche in Esplora file > Proprietà > Dettagli (verifica della CodePage 65001).
- [ ] Solo xls: File > Informazioni > Verifica problemi > **Verifica compatibilità** senza avvisi.
- [ ] Risalvato da Excel nello stesso formato, il file viene riletto da cellstream senza differenze.

L'esito (build di Excel, file, data, anomalie) si annota in un commento sul ticket di origine.

### Fase 1: gli xls

I file si generano, non si committano:

```powershell
cargo run --release --example xls_checklist -- C:\percorso\checklist-xls
```

**Prima di aprirli**: schermo al **100%**, poi **disconnettersi e rientrare** dall'account di Windows (Excel misura le larghezze ai DPI della sessione). Excel chiuso.

Per **ogni** file valgono le voci generali qui sopra che lo riguardano, in particolare: si apre senza dialogo di riparazione; File > Informazioni > Verifica problemi > **Verifica compatibilità** senza avvisi. Poi, file per file:

| File | Cosa guardare |
|---|---|
| `01-properties.xls` | File > Informazioni: titolo `Titolo è € 日本語`, oggetto con emoji, autore `Autore Àccentato`, parole chiave `uno, due, tre`, commenti su due righe, ultimo autore, creato 01/03/2024 e modificato 21/01/2025 (ora locale). Anche in Esplora file > Proprietà > Dettagli: è la verifica della **CodePage 65001** (§16). |
| `02-values.xls` | Ogni riga dice cosa c'è in B. Stringhe (a capo, spazi ai bordi, 32.767 caratteri; la stringa vuota in B5 si scrive come Cell vuota, §9.2), numeri, `VERO`/`FALSO`, gli 8 Error Value (`#GETTING_DATA` compreso), date con il formato di data breve, DateTime, durate `[h]:mm:ss` (36:30:00; quella negativa si vede `####`, Q7). B31 vuota ma con bordo. |
| `03-styles.xls` | Ogni etichetta in A descrive lo Style della cella in B: font, colori, i 13 bordi, allineamenti, a capo, riduci, rotazioni, testo verticale, protezione (Formato celle > Protezione). In fondo i Number Format su `-1234,5` e su una data. |
| `04-palette-57.xls` | Le prime 56 righe: il colore di B è **esatto** (Formato celle > Riempimento > Altri colori > Personalizzati mostra l'RGB di A). La 57ª ha il colore esatto grazie all'`XFExt`, e la riga 59 il font `C90101`, i bordi `01C901`–`01CD01` e 20 livelli di rientro; nelle versioni prima di Excel 2007 il colore più vicino della palette e 15 livelli. |
| `05-widths.xls` | Larghezze di A–J uguali, **in pixel**, a quelle di `column-widths-arial10.xls`: 0 (nascosta), 6, 12, 19, 64, 75, 114, 355, 705, 1790 px. La colonna da 15,5 caratteri mostra 15,57. |
| `06-merged.xls` | Foglio *Merged*: `A1:D1`, `A3:A6`, `C3:E5`, `A10:Z2000` unite. Foglio *Many merges*: 1.100 coppie `A:B` unite (due record `MergeCells`). |
| `07-sst-continue.xls` | 5.000 righe con stringhe lunghe (record `Continue`): A5000 = `row 05000 …`. **Ctrl+Trova** di `row 04321` deve trovarla: è la verifica di `cbOffset` di `ExtSST` (§16). |
| `08-tiny-ministream.xls` | Stream `Workbook` sotto i 4.096 byte, quindi nel mini-stream: si apre e A1 = `tiny`. |
| `09-fat-109.xls`, `10-fat-110.xls` | 109 settori FAT (DIFAT tutto nell'header) e 110 (primo settore DIFAT): il caso che faceva riparare Excel con altre librerie. Si aprono senza riparazione e l'ultima riga ha 20 numeri consecutivi. |
| `11-limits.xls` | Celle `A1`, `IV1`, `A65536`, `IV65536`; Sheet con spazi, non ASCII, 31 caratteri, vuoto. |

Infine: risalvare ogni file da Excel come xls con lo stesso nome e il prefisso `excel-` (per esempio `excel-02-values.xls`) e committarli in questa cartella. **Dati personali**: Excel scrive il nome dell'utente in `WriteAccess` e nell'autore dell'ultima modifica, e nei file senza autore anche nell'autore, preso dall'account Microsoft 365. Prima di risalvare: File > Opzioni > Generale > Nome utente `cellstream`, con "Usa sempre questi valori indipendentemente dall'accesso a Office". Per i file senza Document Properties proprie (tutti tranne `01`): File > Informazioni > Verifica problemi > Controlla documento > "Proprietà documento e informazioni personali" > Rimuovi tutto, poi salvare. Prima del commit si cerca il nome nei byte di ogni file, in ASCII e in UTF-16. Diventeranno fixture da rileggere con cellstream quando esiste il lettore (§15). L'esito si annota nella [checklist della Fase 1](https://github.com/zen-sol/cellstream/issues/64).

### Fase 2: gli xlsx

I file si generano, non si committano:

```powershell
cargo run --release --example xlsx_checklist -- C:\percorso\checklist-xlsx
```

Prima di aprirli valgono le stesse condizioni della Fase 1 (schermo al 100%, disconnettersi e rientrare, Excel chiuso). Per ogni file valgono le voci generali: si apre **senza dialogo di riparazione**, e un elemento omesso che Excel ripara si annota con il file che lo provoca. Poi, file per file:

| File | Cosa guardare |
|---|---|
| `01-properties.xlsx` | File > Informazioni: titolo `Titolo è € 日本語`, oggetto con emoji, autore `Autore Àccentato`, parole chiave `uno, due, tre`, commenti su due righe, ultimo autore, creato 01/03/2024 e modificato 21/01/2025 (ora locale). |
| `02-values.xlsx` | Ogni riga dice cosa c'è in B. Stringhe (a capo, spazi ai bordi, 32.767 caratteri; la stringa vuota in B5 è una Cell vuota), U+0000 tra `a` e `b` e altri caratteri di controllo, `_x0041_` letterale (non deve diventare `A`), numeri (il più piccolo normale, `1E-7`), `VERO`/`FALSO`, gli 8 Error Value (`#GETTING_DATA` compreso), date, DateTime, durate. B35 vuota ma con bordo. |
| `03-styles.xlsx` | Ogni etichetta in A descrive lo Style della cella in B: font (10,3 punti resta 10,3; 1 e 409 punti), riempimento senza `bgColor`, i 13 bordi, allineamenti, a capo, riduci, rotazioni (±45, ±90), testo verticale, protezione. In fondo i Number Format su `-1234,5` e su una data. |
| `04-fonts-600.xlsx` | 600 font distinti, da 6 a 305,5 punti: ogni riga ha la dimensione che dice. Se Excel ripara, il limite dei font diventa 512 (§9.1). |
| `05-widths.xlsx` | Larghezze di A–J uguali, **in pixel**, a quelle di `column-widths-calibri11.xlsx`: 0 (nascosta), 6, 12, 19, 64, 75, 114, 355, 705, 1790 px. |
| `06-merged.xlsx` | Foglio *Merged*: `A1:D1`, `A3:A6`, `C3:E5`, `A10:Z2000` unite. Foglio *Many merges*: 1.100 coppie `A:B` unite. Il file si apre sul secondo foglio, quello attivo (11.12a). |
| `07-shared-strings.xlsx` | 5.000 righe con stringhe lunghe in A e 7 stringhe ripetute in B: A5000 = `row 04999 …`, B5000 = `repeated 1`. |
| `08-number-format-127.xlsx`, `08-number-format-128.xlsx` | Il formato di B1 ha 127 caratteri; nel secondo file, riscritto a mano, 128. Il primo si apre pulito e mostra `1,50xxx…`; il secondo viene riparato ("Record ripristinati: Formato dalla parte /xl/styles.xml") e B1 torna `1,5`. È il limite di §5.3.1: le specifiche dicono 255, Excel si ferma a 127, anche in xls. |
| `09-limits.xlsx` | Celle `A1`, `XFD1`, `A1048576`, `XFD1048576`; Sheet con spazi, non ASCII, 31 caratteri, `A & B <C>`, vuoto. |
| `10-carriage-return-entity.xlsx`, `10-carriage-return-x000D.xlsx` | Il ritorno a capo scritto come `&#13;` nel primo e come `_x000D_` nel secondo, in B1 e nei commenti delle proprietà. In C1 si scrive `=CODICE(STRINGA.ESTRAI(B1;4;1))`: deve dare 13. Si adotta la forma che dà 13 e che Excel mostra uguale nei commenti (§16). |

Oltre a quanto sopra, la checklist prova i punti che le specifiche non chiudono ([spec §16](../../../../../docs/spec/v1/16-rischi-e-verifiche-durante-l-implementazione.md)):

- pacchetto minimo di §9.1: nessun `sheetViews`, `sheetFormatPr`, `pageMargins`, `bookViews`, Theme né `docProps/app.xml`, con `[Content_Types].xml` come ultima entry dello ZIP;
- Error Value `#GETTING_DATA` come `<v>`;
- una stringa con U+0000 e con altri caratteri di controllo (`_xHHHH_`) e una con `_x0041_` letterale;
- un ritorno a capo (U+000D) nel testo di una Cell e di una Document Property, in due file: uno scritto con `&#13;`, l'altro con `_x000D_`;
- un riempimento a tinta unita senza `bgColor`;
- un Number subnormale (Excel lo rilegge come 0: ora dà `InvalidValue`, §9.1);
- 600 font distinti, un font da 10,3 punti;
- Number Format da 127 e da 128 caratteri (in origine 255 e 256: Excel ripara già da 128, §5.3.1).

Infine: risalvare ogni file come xlsx con il prefisso `excel-` e committarli in questa cartella, con le stesse precauzioni della Fase 1 per i dati personali (nome utente `cellstream`; Controlla documento > Rimuovi tutto in tutti i file tranne `01`). In più, **salvare da una cartella che non contiene il nome utente**, per esempio `C:\cellstream-fixtures\`: Excel scrive il percorso in `xl/workbook.xml` (`x15ac:absPath`) e Controlla documento non lo toglie. Prima del commit si cerca il nome utente in tutte le parti decompresse. Si saltano `08-number-format-128.xlsx`, che Excel ripara, e `10-carriage-return-x000D.xlsx`, che Excel rilegge uguale all'altro.

**Esito** (2026-11-20, Excel per Microsoft 365 versione 2610, build 16.0.20527.20196), con i dettagli nel [ticket della Fase 2](https://github.com/zen-sol/cellstream/issues/79#issuecomment-7046897104):
- tutti i file si aprono senza riparazione, tranne i Number Format da 128 caratteri in su: il limite scende a 127 (spec §5.3.1);
- un Number subnormale viene letto come 0, quindi ora dà `InvalidValue` (§9.1);
- le due forme del ritorno a capo si rileggono uguali e si resta su `&#13;`;
- il pacchetto minimo regge.

**Fixture da generare prima della Fase 4**: un xlsx salvato da Excel con gli errori nuovi (`#SPILL!`, `#CALC!`, `#FIELD!`, `#BUSY!`, ...) come Rich Value, per vedere il `<v>` di ripiego e i nomi delle parti `richData` (spec §9.1, Lettura).

### Fase 3: le Formule

Gli xls si generano con lo stesso esempio della Fase 1 (`cargo run --release --example xls_checklist -- C:\percorso\checklist-xls`), che aggiunge i file da `12` a `14`. Le condizioni sono quelle delle Fasi 1 e 2: schermo al 100%, disconnettersi e rientrare, Excel chiuso. Per ogni file: si apre **senza dialogo di riparazione** e la **Verifica compatibilità** non dà avvisi.

| File | Cosa guardare |
|---|---|
| `12-formulas.xls` | Foglio *Formulas*: in A il testo di ogni Formula del campione del compilatore (tutte le classi di Ptg, operatori, riferimenti locali, ad altri Sheet e 3D, token Mem, IF, CHOOSE, funzioni array e volatili, `#REF!`), in B la Formula con il Cached Result, in C il risultato atteso, in D il controllo. **All'apertura**, poi dopo **Ctrl+Alt+F9**: D dice `ok` su ogni riga (Ctrl+Trova `DIFF` non trova nulla). Sulle stesse righe, la Formula in B mostrata da Excel deve essere quella di A, salvo gli spazi e le maiuscole. `=SUM(F2:F3 F3:F4)` è il caso di Q47 (`PtgMemFunc` al posto di `PtgMemArea`). Foglio *Recalc*: `=1+1` scritta con il Cached Result 5; si annota se all'apertura Excel mostra 5 (tiene il Cached Result) o 2 (ricalcola), poi Ctrl+Alt+F9 deve dare 2 (§5.2). Gli Sheet citati vengono dopo le Formule. |
| `13-formula-results.xls` | Un Cached Result per tipo di `FormulaValue`: numero, String, Bool (`VERO`), errore (`#N/D`), stringa vuota e nessun risultato (entrambi vuoti, tipo 3), data con il formato di data breve, String da 32.767 caratteri e da 20.000 `€` (record `String` e `Continue` da 8.224 byte, Q34: C mostra la lunghezza) e una Formula con allineamento Riempimento (`fFill`). Dopo Ctrl+Alt+F9 nessun valore cambia. |
| `14-formula-limits.xls` | Formule ai limiti di [MS-XLS] 2.5.198.104 e di Ftab: 8 funzioni annidate, 8 IF annidati, SUM con 30 argomenti, CHOOSE con 29 scelte, 40 operandi in attesa, 1.799 byte pesati, tre costanti da 255 caratteri. Ogni etichetta in A dice il risultato; dopo Ctrl+Alt+F9 non cambia. Oltre questi limiti cellstream rifiuta la Formula, mentre Excel scrive `#VALUE!` (`formula-probes.xls`). |

Verificati prima con l'oracolo LibreOffice (§12): tutti i controlli di `12-formulas.xls` danno `ok` tranne `INDIRECT("data!A1:A3")`, che LibreOffice valuta `#RIF!` perché legge il testo con la propria sintassi (`data.A1:A3`); in Excel deve dare 6. Da quando l'atteso di `=SUM(TRANSPOSE(data!A1:A3))` è `#VALUE!`, come in Excel (esito qui sotto), LibreOffice dà `DIFF` anche lì, perché calcola 6.

Infine: risalvare ogni file da Excel come xls con il prefisso `excel-`, con le stesse precauzioni della Fase 1 per i dati personali, e committarli in questa cartella.

**Esito degli xls** (2026-11-21, Excel per Microsoft 365, build 16.0.20527), con i dettagli nel [ticket della Fase 3](https://github.com/zen-sol/cellstream/issues/102):
- `12` e `14` si aprono puliti e superano la Verifica compatibilità; dopo Ctrl+Alt+F9 nulla cambia;
- `13` dava "Errore nel file. Possibile perdita di dati". Dividendo il file un caso alla volta, la causa è una Formula `=""`, con il Cached Result stringa vuota o senza, perché il BOF dichiarava `verXLHigh` e `verLastXLSaved` = 0. Con 7 (Excel 2013) o 8 (ciò che scrive Excel 16) si apre pulito; cellstream scrive ora 7 (spec §9.2). Le String lunghe divise in record da 8.224 byte reggono (Q34);
- foglio *Recalc*: Excel mostra 2, cioè ricalcola all'apertura, con qualunque versione nel BOF: manca `RecalcId` ([#148](https://github.com/zen-sol/cellstream/issues/148));
- `INDIRECT("data!A1:A3")` dà 6;
- l'unico `DIFF` è `=SUM(TRANSPOSE(data!A1:A3))`: Excel dà `#VALUE!` (intersezione implicita, l'argomento di TRANSPOSE è di classe value), come nella prova 102 di `formula-probes.xls`. Il 6 atteso veniva da LibreOffice, che calcola TRANSPOSE come matrice; ora l'atteso è `#VALUE!`. Lo stesso in `11-formulas.xlsx`, dove Excel mostra `=SUM(TRANSPOSE(@data!A1:A3))`.

Gli xlsx si generano con l'esempio della Fase 2 (`cargo run --release --example xlsx_checklist -- C:\percorso\checklist-xlsx`), che aggiunge i file da `11` a `16`. Le coppie da `12` a `16` sono un file scritto da cellstream e una copia riscritta oltre ciò che cellstream scrive, come `08-number-format-128.xlsx`.

| File | Cosa guardare |
|---|---|
| `11-formulas.xlsx` | Lo stesso campione di `12-formulas.xls` (stesso controllo in D, **all'apertura e dopo Ctrl+Alt+F9**), più i casi di §16 propri di xlsx: spazi conservati (`=SUM( data!A1 , data!A2 )` si mostra con gli spazi), `CONCAT` e `XLOOKUP` (`_xlfn.` nel file, nascosto in Excel), costante matrice, `DATA!A1` collegato allo Sheet `data`, precedenza fra unione e intersezione (`=SUM((data!A1:B2,data!B2:C3 data!B2))` = 17), un Cached Result con U+0001 (`_x0001_` nel `<v>`), `_x0041_` letterale (`_x005F_x0041_` in `<f>` e `<v>`, Excel deve mostrare `_x0041_`), nomi non definiti, `XFE1` e `_xlfn.MYFUNCTION` (`#NOME?` **senza riparazione**), `=""` con il Cached Result stringa vuota e, nell'ultima riga, senza Cached Result. Foglio *Recalc* come in xls: con `calcPr` assente, Excel mostra 5 o 2 all'apertura? Si annota in §5.2. |
| `12-formula-8192-characters.xlsx`, `12-formula-8193-characters.xlsx` | Formula di 8.192 caratteri (4106); la copia ne ha 8.193. La prima si apre pulita; della seconda si annota se Excel ripara o rifiuta. |
| `13-formula-64-levels.xlsx`, `13-formula-65-levels.xlsx` | 64 funzioni annidate (1); la copia 65. |
| `14-formula-255-arguments.xlsx`, `14-formula-256-arguments.xlsx` | SUM con 255 argomenti (32640); la copia 256. |
| `15-formula-255-character-constant.xlsx`, `15-formula-256-character-constant.xlsx` | Costante di testo da 255 caratteri (LEN = 255); la copia 256. |
| `16-let-xlpm.xlsx`, `16-let-_xlpm.xlsx` | `LET(x,1,x+1)` = 2, con i parametri `xlpm.x` come scrive [MS-XLSX] 2.2.2 e, nell'altro, `_xlpm.x`. Dalla #790 cellstream scrive `16-let-_xlpm.xlsx`, e la copia riscritta è `16-let-xlpm.xlsx`. Si adotta la forma che Excel apre senza riparazione (§9.1). |

Ciò che regge oltre il limite di cellstream (le copie) o la forma di `LET` che Excel ripara si riportano in §5.2 e §9.1. Verificati prima con LibreOffice: in `11-formulas.xlsx` tutti i controlli danno `ok` tranne due stranezze note di LibreOffice con l'xlsx: non decodifica `_x005F_` (§16) e legge l'Error Value `#REF!` di una costante e di `=#REF!+1` come `#NOME?` (in xls lo legge giusto). Come in xls, dà 6 invece di `#VALUE!` per `=SUM(TRANSPOSE(data!A1:A3))`. Excel decide.

Infine si risalvano come xlsx con il prefisso `excel-` i file che Excel apre senza riparazione, con le precauzioni della Fase 2 per i dati personali e il percorso.

**Esito degli xlsx** (2026-11-21, Excel per Microsoft 365, build 16.0.20527), con i dettagli nel [ticket della Fase 3](https://github.com/zen-sol/cellstream/issues/102):
- `11-formulas.xlsx` si apre pulito; spazi conservati, `CONCAT` e `XLOOKUP` senza `_xlfn.`, `_x0041_` letterale, `#NOME?` per `XFE1` e `_xlfn.MYFUNCTION`, `=""` vuoto a vista. Tutti i controlli danno `ok` tranne `=SUM(TRANSPOSE(data!A1:A3))`, che Excel mostra come `=SUM(TRANSPOSE(@data!A1:A3))` e calcola `#VALUE!`, come in xls: ora è l'atteso;
- foglio *Recalc*: Excel mostra 2, cioè con `calcPr` assente ricalcola all'apertura (spec §5.2, §9.1);
- 8.192 caratteri e 255 argomenti si aprono puliti; con 8.193 caratteri e 256 argomenti Excel ripara il file ("Record rimossi: Formula dalla parte /xl/worksheets/sheet1.xml") e lascia solo il Cached Result;
- 65 livelli di funzioni annidate e una costante da 256 caratteri si aprono puliti, con la Formula intera: Excel li accetta in lettura oltre i limiti di cellstream, che restano 64 e 255 ([#152](https://github.com/zen-sol/cellstream/issues/152));
- `LET` con `xlpm.x` si apre pulito e si mostra come `=LET(x,1,x+1)`; con `_xlpm.x` Excel toglie la Formula. Vale solo per la build 20527: con la 20625 è il contrario, e cellstream scrive `_xlpm.` (§9.1; [sotto](#let-e-lambda-in-xlsx-790-excel-16020625)).
- **Ciò che Excel scrive risalvando** (le copie `excel-`): i parametri di `LET` diventano `_xlpm.` (`_xlfn.LET(_xlpm.x,1,_xlpm.x+1)`, lo stesso testo della copia che Excel ripara) e `workbook.xml` dichiara `microsoft.com:LET_WF` in `<xcalcf:calcFeatures>`, che con ogni probabilità rende valido `_xlpm.`. La costante da 256 caratteri diventa `_xlfn._LONGTEXT("…")`, una funzione nascosta fuori dalla tabella di [MS-XLSX] 2.2.3 ([#152](https://github.com/zen-sol/cellstream/issues/152)). Il lettore nasconde `_xlpm.` (spec §5.2).

### `LET` e `LAMBDA` in xlsx (#790, Excel 16.0.20625)

Provato il 2026-12-22 per [#790](https://github.com/zen-sol/cellstream/issues/790) con `Workbooks.Open` via COM e `DisplayAlerts` spento; nessuna fixture nuova.

- Con i parametri `xlpm.x` (`16-let-xlpm.xlsx`) il file **non si apre**, con o senza `calcFeatures`, e senza non lo apre neanche la riparazione (con, non provata); con `_xlpm.x` si apre, con o senza `calcFeatures`. La build 20527 faceva il contrario, su file senza `calcFeatures`: non è più installata, quindi non si sa se con le `calcFeatures` aprisse `_xlpm.`.
- Excel salva `microsoft.com:LET_WF` e `microsoft.com:LAMBDA_WF` fra le `calcFeatures` di `workbook.xml`; cellstream dichiara solo queste due, quando il Workbook ha una `LET` o una `LAMBDA`.
- Un file di cellstream con `_xlpm.` e `calcFeatures`, e il Cached Result sbagliato (99) in ogni Cell, si apre senza riparazione e si ricalcola: `=LET(x,2,y,x+1,y*x)` 6, `=LET(area,LAMBDA(x,y,x*y),area(3,4))` 12, `=SUM(MAP({1,2,3},LAMBDA(a,a*2)))` 12, `=REDUCE(0,{1,2,3},LAMBDA(acc,v,acc+v))` 6, `=LET(sum,1,SUM(2,3)+sum)` 6, `=1+1` 2.
- Senza `cm` Excel mostra l'`@` dell'intersezione implicita dove una matrice sarebbe possibile (`=@LET(area,LAMBDA(x,y,@x*@y),area(3,4))`), con lo stesso valore.

### Chiamate immediate, `LAMBDA(…)(…)` (#203, Excel 16.0.20625)

Provato il 2026-12-22 per [#203](https://github.com/zen-sol/cellstream/issues/203) con `Range.Formula2` in en-US; nessuna fixture nuova.

- Excel **accetta** `=LAMBDA(x,x)(1)`, `=(LAMBDA(x,x))(1)`, `=LET(f,LAMBDA(x,x),f)(1)`, `=IF(TRUE,LAMBDA(x,x),1)(1)`, `=INDEX(B1:B2,1)(1)`, `=LAMBDA(1)()`, `=LAMBDA(x,x)( 1 )`, `f(1)(2)` con `f` parametro o nome definito, `=myUdf(1)(1)`, `=B1(1)`, `=(B1)(1)`, `=B1:B2(1)`, `=B:B(1)`, `=(B1,B2)(1)`, `='S1'!B1(1)`, `='S1'!g(1)`, `=#REF!(1)`, `=B1#(1)#`, e il risultato come operando di `:`, `,`, intersezione, `#`, `%` e `@`.
- Excel **rifiuta** `=SUM(1)(1)`, `=ABS(1)(1)`, `=LOG10(1)(1)`, `='S1'!SUM(1)`, `=1(1)`, `="a"(1)`, `={1,2}(1)` e `=LAMBDA(x,x) (1)`.
- In xlsx il testo resta quello, coi prefissi: `_xlfn.LAMBDA(_xlpm.x,_xlpm.x)(1)`, `_xlfn.ANCHORARRAY(_xlfn.LAMBDA(_xlpm.x,B1)(1))`, quasi sempre con `t="array"` e `cm="1"`. In xls la Cell si rilegge `=#VALUE!`, in ods la Formula si perde.
- 15 Formule scritte da cellstream, senza `t="array"` né `cm` e col Cached Result sbagliato (99), si aprono senza riparazione e si ricalcolano: `=LAMBDA(x,LAMBDA(y,x+y))(1)(2)` 3, `=SUM(LAMBDA(x,B1:B2)(1):B3)` la somma di B1:B3. Excel ci mostra l'`@` dell'intersezione implicita, come sotto #790.

### La fixture `immediate-calls` (#792 10.9 R15, Excel 16.0.20625)

Generata il 2026-12-24 con `-Only immediate-calls`. Excel salva tutto in `C:\cellstream-fixtures`, perché nell'ods scrive `='S1'!g(1)` come riferimento al file, col percorso.

- Il log conferma le 8 forme rifiutate, con `Range.Formula2`. `='S1'!g(1)`, con `g` nome del Workbook, è salvata `[0]!g(1)` in xlsx (cellstream la rilegge `=g(1)`).
- `-written` si apre senza riparazione e si ricalcola: nessun 99 resta. Le due chiamate di `g`, che la copia di cellstream non ha, danno `#NAME?`.
- **xls**: Excel, riaprendolo, mostra ancora il testo delle chiamate di un riferimento (`B1(1)`, `(B1)(1)`, `B1:B2(1)`, `B:B(1)`, `(B1,B2)(1)`, `'S1'!B1(1)`, `INDEX(B1:B2,1)(1)`, `myUdf(1)(1)`, `#REF!(1)`, `B1#(1)#`); cellstream le legge con quel testo ([#818](https://github.com/zen-sol/cellstream/issues/818)). Tutte le altre, `LET` comprese, sono `=#VALUE!`.
- **ods**: Excel non scrive la Formula delle chiamate immediate, né di `LET(area,LAMBDA(x,y,x*y),area(3,4))`, che chiama un parametro; scrive le altre `LET` e `LAMBDA`. LibreOffice, aprendo l'xlsx, dà `Err:509` o `Err:508` alle chiamate immediate.
- **`{TRUE();1}` in ods**: l'ods di `=SUM({TRUE,1})` con `{TRUE();1}` al posto di `{TRUE;1}`, che Excel apre senza la Formula (`HasFormula` falso, resta il valore) e LibreOffice 26.8.3.1 mostra `Err:539`.

### La fixture `optional-parameters` (#616, Excel 16.0.20625)

Generata il 2026-12-24 con `-Only optional-parameters`. Il log ha le forme digitate (`typed`), i testi di `<f>` messi in un xlsx di Excel (`opened`) e ciò che Excel mostra di ogni copia.

- Excel salva `=LAMBDA(a,[b],IF(ISOMITTED(b),a,a+b))(5)` come `_xlfn.LAMBDA(_xlpm.a,_xlop.b,IF(_xlfn.ISOMITTED(_xlpm.b),_xlpm.a,_xlpm.a+_xlpm.b))(5)`. Gli spazi attorno a `[b]` si accettano, e Excel li toglie.
- Digitando, **rifiuta** `[ b ]`, `[1]`, `[a.b]` (come `a.b`), un obbligatorio dopo un facoltativo, `LET([x],1,x)`, `LAMBDA([b])` e un parametro, facoltativo o no, che comincia con `xlop.`, `_xlop.`, `xlpm.` o `_xlpm.`. Accetta `[A1]`, come `A1`, che cellstream rifiuta (§9.1: un parametro è un nome).
- In un file **non apre** un obbligatorio dopo un facoltativo, `xlop.b` (la forma della grammatica di [MS-XLSX] 2.2.2), `[b]`, `_xlop.8` e `_xlop.` in una `LET`. Apre `_XLOP.b`, `_xlop.a.b`, `_xlop.A1` e `_xlpm._xlop.b`, che mostra `_xlop.b`; `_xlop.b` nel corpo resta `_xlop.b`, `#NOME?`.
- **xls**: ogni Formula si rilegge `=#VALUE!`. **ods**: Excel scrive solo quella di `MAP`, con `_xlop.y`; delle altre, tutte con una chiamata immediata o di un parametro, resta il valore.
- `-written` si apre e si ricalcola: 5, 8, 1, 3, 12, 3, senza più i 99.

### I limiti dei Writer (`limits/`, #792 10.9 R16, Excel 16.0.20625)

Generati il 2026-12-24 con `-Only limits`.

- `<f>` di 8.192 caratteri si apre, di 8.193 no: i prefissi `_xlfn.` contano; 8.192 caratteri che con `_x005F_` sono di più si aprono.
- In ods Excel apre il file e tiene la Formula fino a 8.191 caratteri dopo l'`=`; a 8.192 la toglie. Il Writer ne accetta 8.191.
- Una condizione fuori da `excel_holds` fa rifiutare l'intero xlsx e, in xls, toglie il formato (`General`): i 17 numeri coincidono con la regola.
- Con `<mergeCells>` prima di `<sheetData>` Excel non apre il file.
- `CONCAT` con 31 argomenti si digita e si salva in xls, ma Excel lo riapre come `=#VALUE!`, come lo legge cellstream; con 30 (31 `cparams`) resta.

### `XFCRC`, `XFExt` e `Theme` (`xf-ext/`, #792 10.9 R17, Excel 16.0.20625)

Generati il 2026-12-24 con `-Only xf-ext`.

- Excel conferma le regole di §9.2: un `XFCRC` sbagliato, assente o dopo l'`XFExt` lascia il colore della palette, di due ne basta uno che torna, un secondo `XFExt` cambia solo le proprietà che ha, l'automatico è assente, di una sfumatura l'xlsx risalvato ha il `gradientFill`, che cellstream non legge, e l'xls la tinta unita dell'XF.
- **Font di Normal**: il colore del font di `XFExt` vale solo se l'XF usa un record `Font` diverso dal primo; con `ifnt` 0 (B2 di `cells`) Excel lo ignora, e cellstream con lui (§9.2, 10.9 R17).

**In scrittura** ([Fase 11, 11.3e](https://github.com/zen-sol/cellstream/issues/827), 2026-12-25, `excel-04-palette-57.xls` risalvata con `-Only palette-checklist`):

- Excel mostra i colori esatti dei nostri `XFExt`, font, riempimento, bordi e diagonali, e i livelli di rientro oltre 15; anche con 4.000 riempimenti diversi. Accetta un `XFExt` senza proprietà.
- **`fHasXFExt`** ([MS-XLS] 2.5.20): senza quel bit Excel prende per uno solo gli XF con gli stessi dati, e dà a tutti i colori dell'ultimo `XFExt`, anche a un XF della palette che non ne ha. Col bit restano distinti, come nei file che salva lui, che ha 300 XF con pochi dati diversi.
- LibreOffice non legge `XFExt`: mostra il colore più vicino della palette e 15 livelli.

### Fase 4: `rich-errors` e `theme-colors` (Excel 16.0.20625)

Generate il 22 novembre 2026 con `-Only rich-errors,theme-colors` ([Fase 4, 4.22](https://github.com/zen-sol/cellstream/issues/178)). Il log è `generation-log-rich-errors-theme-colors.json`, con il testo mostrato e la `Formula2` di ogni caso di `rich-errors`.

`rich-errors.xlsx`:

- `#SPILL!` (B2) e `#CALC!` (B4) come Cached Result, e i loro valori incollati (B6, B7): `t="e"`, `vm="1"` o `vm="2"`, `<v>#VALUE!</v>`. B6 e B7 riusano il `vm` di B2 e B4. `xl/richData/rdrichvalue.xml` ha due `<rv>`: struttura `_error` con `errorType` 8 (più `colOffset` 1, `rwOffset` 0, `subType` 1) e struttura `_error` con `errorType` 13 (più `subType` 3). Parti: `xl/metadata.xml`, `xl/richData/rdrichvalue.xml`, `rdrichvaluestructure.xml`, `rdRichValueTypes.xml`.
- `=SUM(F2#)` è `SUM(_xlfn.ANCHORARRAY(F2))`.
- `@` sta nel file solo dentro una Formula che si espande: `=D2:D4+@F2:F4` è `D2:D4+_xlfn.SINGLE(F2:F4)` e `=SEQUENCE(@D2:D4)` è `_xlfn.SEQUENCE(_xlfn.SINGLE(D2:D4))` (`t="array"`, `cm="1"`). `=@D2:D4` e `=@INDEX(D2:D4,0)`, che non si espandono, sono `D2:D4` e `INDEX(D2:D4,0)`: Excel mostra l'`@` ma non lo scrive.
- `=SUM(D2,` a capo `D3)`: in `<f>` c'è un CR LF letterale (byte 0D 0A), che un lettore XML riceve come LF.
- `#SPILL!` di una Formula bloccata ha `<f t="array" aca="1" ref="B2" ca="1">`: il `ref` è la sola Cell.

`theme-colors.xls` (aggiunta per la [#792](https://github.com/zen-sol/cellstream/issues/792) 10.6b) dà gli stessi colori della xlsx, dagli `XFExt` e dal record `Theme`.

`theme-colors.xlsx` e `theme-colors.ods` (riempimenti B2:I13, font K2:R13):

- Con tinta 0 i 12 colori di tema danno nell'ods l'RGB del Theme nell'ordine 0 = `lt1`, 1 = `dk1`, 2 = `lt2`, 3 = `dk2`, poi `accent1`–`accent6`, `hlink`, `folHlink`; `dk1` e `lt1` sono `sysClr` e valgono il loro `lastClr`. Lo `XlThemeColor` 1 di COM (`xlThemeColorDark1`) è l'indice 0, cioè il bianco.
- Le tinte che Excel scrive sono quantizzate: 0,25 diventa `0.249977111117893` (8191/32767), −0,5 diventa `-0.499984740745262`.
- HLSMAX 240 con la luminanza tinta troncata e i canali arrotondati riproduce 85 riempimenti su 96; gli 11 diversi (nero con le tinte positive, alcuni accenti a 0,25 e accent6 da 0,4 a 0,8) lo sono di 1–2 per canale ([#214](https://github.com/zen-sol/cellstream/issues/214)). I font danno gli stessi RGB dei riempimenti.

### Fase 4: `sst-rich-continue` (Excel 16.0.20625)

Generata il 22 novembre 2026 con `-Only sst-rich-continue` ([Fase 4, 4.26c](https://github.com/zen-sol/cellstream/issues/178)). La SST ha 500 stringhe in 14 frammenti (il record `SST` e 13 `Continue`). Dei 13 confini, 8 cadono dentro `rgRun` e 5 dentro i caratteri; nessuno fra due stringhe. Leggendo senza byte di flag nei `Continue` che cadono in `rgRun` si ritrovano esattamente le 500 stringhe attese; con il byte di flag a ogni confine, come vorrebbe la lettera di [MS-XLS] 2.5.293, la lettura si sfasa dopo 23 stringhe. Excel in italiano ha rifiutato tutte le 200 guide fonetiche (`Phonetics.Add`, nota nel log): la fixture non ha `ExtRst` ([#220](https://github.com/zen-sol/cellstream/issues/220)).

### Fase 6: gli ods

Una checklist breve ([Grilling della Fase 6](https://github.com/zen-sol/cellstream/issues/348), Q18): Excel apre gli ods scritti da cellstream senza ripararli e li risalva come ods; le copie risalvate diventano fixture e si rileggono. I file sono quelli della Fase 2 e della Fase 3 che non provano un limite proprio di xlsx o di xls, con gli stessi dati quando l'ods li può tenere:

```powershell
powershell -ExecutionPolicy Bypass -File crates\cellstream\tests\files\excel\make-fixtures.ps1 -Only ods-checklist
```

Lo lancia l'agente, come le altre fixture, dopo che l'utente ha preparato le stesse condizioni: schermo al 100%, disconnettersi e rientrare, Excel chiuso, e in più il nome utente di Excel `cellstream` (File > Opzioni > Generale, con "Usa sempre questi valori indipendentemente dall'accesso a Office"), senza il quale lo script si ferma. `ods-checklist` non fa parte del giro completo: si chiede solo con `-Only`. In `C:\cellstream-fixtures\checklist-ods` (un percorso senza il nome utente) lo script:

1. scrive gli ods con `cargo run --release --example ods_checklist`;
2. li apre uno alla volta in Excel. Con `DisplayAlerts` spento Excel non mostra il dialogo di riparazione: nel log, `refused` dice che Excel non l'ha aperto, `repairLogs` riporta i rapporti `error*.xml` comparsi in `%TEMP%` e `caption` il titolo della finestra. Una riparazione dovrebbe lasciare un segno in uno di questi campi, ma nessuno è garantito: in caso di dubbio l'utente riapre il file a mano;
3. annota ciò che Excel mostra: Document Properties di `01`, testo e Formula delle celle B di `02`, larghezze in pixel di `05`, aree unite di `06`. Per `11` annota i controlli diversi da `ok` all'apertura e il valore del foglio *Recalc*;
4. toglie i dati personali da tutti i file tranne `01` e risalva come `excel-<nome>.ods`;
5. per `11`, dopo il salvataggio, fa `CalculateFull` (Ctrl+Alt+F9) e annota di nuovo i controlli; il file salvato resta quello dell'apertura;
6. cerca il nome dell'account di Windows nelle parti decompresse di ogni copia, poi la copia in questa cartella.

Tutto finisce nel campo `odsChecklist` di `generation-log-ods-checklist.json`. Poi, file per file:

| File | Cosa guardare |
|---|---|
| `01-properties.ods` | Le Document Properties di `01-properties.xlsx`: titolo `Titolo è € 日本語`, oggetto con emoji, autore `Autore Àccentato`, parole chiave `uno, due, tre`, commenti su due righe, ultimo autore, creato 01/03/2024 e modificato 21/01/2025 (ora locale). |
| `02-values.ods` | Ogni riga dice cosa c'è in B. I Value di `02-values.xlsx` che l'ods può tenere (niente `#GETTING_DATA` né caratteri che XML 1.0 rifiuta, che danno `InvalidValue`, §9.3), più un TAB (`<text:tab/>`) e tre spazi di fila (`<text:s/>`). Gli Error Value costanti si scrivono come Formula (`of:=#N/A`, §9.3), come li scrive Excel: si annota come li mostra. Date, DateTime e durate con il formato che il data style dichiara. |
| `03-styles.ods` | Gli Style di `03-styles.xlsx`: ogni etichetta in A descrive lo Style della cella in B; in fondo i Number Format su `-1234,5` e su una data, tradotti in data style. |
| `05-widths.ods` | Larghezze di A–J uguali, **in pixel**, a quelle di `column-widths-calibri11.ods`: 0 (nascosta), 6, 12, 19, 64, 75, 114, 355, 705, 1790 px. |
| `06-merged.ods` | Foglio *Merged*: `A1:D1`, `A3:A6`, `C3:E5`, `A10:Z2000` unite. Foglio *Many merges*: 1.100 coppie `A:B` unite. Il secondo foglio è quello attivo (11.12a): LibreOffice lo apre, Excel mostra il primo. |
| `11-formulas.ods` | Il campione di `11-formulas.xlsx` tradotto in OpenFormula (§9.3), con il controllo in D: **all'apertura e dopo Ctrl+Alt+F9** D dice `ok` su ogni riga. In più: costante matrice (`{1;2|3;4}`), unione `~` e intersezione `!` (`=SUM((data!A1:B2,data!B2:C3 data!B2))` = 17), `CONCAT` e `XLOOKUP` (`COM.MICROSOFT.` nel file), `=""`. Foglio *Recalc*: si annota se Excel mostra 2 (ricalcola all'apertura) o 5. |

Verificati prima con LibreOffice 26.8 (ricalcolo all'apertura): in `11-formulas.ods` tutti i controlli danno `ok` tranne `=SUM(TRANSPOSE(data!A1:A3))`, che LibreOffice calcola 6 come negli xls e negli xlsx; il foglio *Recalc* mostra 2.

Si committano le copie `excel-` dei file che Excel apre senza riparazione, insieme al log, dopo aver cercato a mano nelle parti decompresse anche il nome e il cognome dell'utente.

**Esito** (2026-11-30, Excel per Microsoft 365, build 16.0.20625, `generation-log-ods-checklist.json`):
- Excel apre tutti e sei i file senza rifiuti né rapporti di riparazione, e il titolo della finestra è il nome del file;
- `01`: le Document Properties si leggono come scritte, con le date nell'ora locale;
- `02`: tutti i Value come scritti, tranne due casi. Il TAB (`<text:tab/>`) diventa uno spazio, e Excel lo risalva così. La Duration negativa (`-PT01H00M00S`) diventa `#VALUE!`, risalvata come `of:=#VALUE!`. LibreOffice rilegge entrambi i casi come scritti. Dalla [#792](https://github.com/zen-sol/cellstream/issues/792) 10.2c la Duration negativa è un `float` in giorni ([#433](https://github.com/zen-sol/cellstream/issues/433)): la checklist riscritta e risalvata il 2026-12-23 la tiene. Gli Error Value costanti si mostrano come Formula (`=#N/A`);
- `05`: larghezze in pixel uguali a quelle di `column-widths-calibri11`, 15,5 caratteri mostrati 15,57;
- `06`: `A1:D1` e `A10:Z2000` unite;
- `11`: tutti i controlli danno `ok`, all'apertura e dopo `CalculateFull`, compreso `=SUM(TRANSPOSE(data!A1:A3))` (`#VALUE!`). Il foglio *Recalc* mostra 2, cioè Excel ricalcola all'apertura;
- nessuna copia contiene nome, cognome o account dell'utente; `dc:creator` è `cellstream`.

Rigenerata il 2026-12-23, stessa build, con gli ods scritti dopo la 10.2b di [#792](https://github.com/zen-sol/cellstream/issues/792): stesso esito, e in `03` una Date con un Number Format che non è una data mostra e tiene quel formato.

### Fase 8: 3D al contrario in xls (da fare)

[#523](https://github.com/zen-sol/cellstream/issues/523) 8.17 R58, spec §9.2: cellstream scambia a `finish()` gli estremi di un 3D scritto al contrario nell'ordine dei `BoundSheet8`, come Excel fa per le aree al contrario (`formula-probes.xls`, Q37). Da verificare:

- [ ] In un Workbook nuovo con gli Sheet `data` e `S3` (in quest'ordine, 1 in A1 di entrambi), digitare in `data` `=SUM(S3:data!A1)` e salvare come xls: Excel deve mostrare `=SUM(data:S3!A1)` con valore 2, e nell'`XTI` dell'`ExternSheet` `itabFirst` < `itabLast`. Se Excel tiene l'ordine digitato, la decisione va rivista.
- [ ] Lo stesso testo scritto da cellstream (`=SUM(S3:data!A1)` con Cached Result 2): si apre senza riparazione, mostra `=SUM(data:S3!A1)` e dopo Ctrl+Alt+F9 dà 2.
