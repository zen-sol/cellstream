# Fixture convertite da LibreOffice

Ogni xlsx di [`../excel/`](../excel/README.md) convertita in ods da LibreOffice headless, con lo stesso nome. Danno il dialetto ods di LibreOffice (stili con nome ed ereditarietà, data style, `ORG.OPENOFFICE.*`), diverso da quello degli ods salvati da Excel; l'oracolo del lettore le rilegge contro l'xlsx d'origine (spec §12, [Grilling della Fase 6](https://github.com/zen-sol/cellstream/issues/348), Q16). Gli xlsx sono file nostri, quindi anche le conversioni si committano.

## Come si rigenerano

```sh
CELLSTREAM_SOFFICE="C:/Program Files/LibreOffice/program/soffice.exe" cargo xtask libreoffice fixtures
# oppure solo alcune fixture, per nome senza .xlsx:
CELLSTREAM_SOFFICE=... cargo xtask libreoffice fixtures values styles
```

Il comando converte una xlsx alla volta (due `soffice` si contendono il profilo) con un profilo proprio in `target/libreoffice-fixtures/`, lo stesso di `cargo xtask corpus compare`: lingua en-US, anche dell'interfaccia (`UILocale`), e **nessun ricalcolo all'apertura** (`OOXMLRecalcMode`), così ogni Formula tiene il Cached Result dell'xlsx e l'oracolo confronta il formato, non il motore di calcolo di LibreOffice (decisione dell'utente, [#357](https://github.com/zen-sol/cellstream/issues/357) 6.3). Una conversione fallita non ferma le altre: alla fine il comando esce con un errore che elenca i file non convertiti, quindi un giro completo fallisce sempre per la cifrata qui sotto.

Rigenerare cambia i byte (LibreOffice registra date e versione in `meta.xml`): si rigenera solo per una fixture nuova o per un'altra versione di LibreOffice, e in quel caso si rigenerano tutte.

## Generazione

Il 2026-12-23 con LibreOffice 26.8.3.1 (build `861effc5289d539f15c4c18d1ba8579ffd78728b`, Windows x86-64; la versione è anche in `meta:generator` di ogni `meta.xml`), con l'interfaccia in inglese ([#393](https://github.com/zen-sol/cellstream/issues/393)); le fixture aggiunte dopo si sono convertite con la stessa versione, le ultime il 2026-12-27 ([Fase 11, 11.11 R36](https://github.com/zen-sol/cellstream/issues/827)): oggi 110 ods su 114 xlsx. Rispetto alla generazione del 2026-11-29, stessa versione con l'interfaccia in italiano, cambiano solo i nomi degli Error Value, `Pagina` e `Estremità linea` negli stili, l'ordine delle pagine master e i risultati di `NOW`, `TODAY`, `RAND` e `RANDARRAY`, che LibreOffice ricalcola sempre.

Non convertite: `protection-encrypted.xlsx`, `protection-encrypted-255.xlsx` e `protection-encrypted-written-resaved.xlsx`, cifrate con password (LibreOffice headless esce con il codice 1), e `velvet-sweatshop.xlsx`.

## File cifrati ([Fase 11, 11.8d](https://github.com/zen-sol/cellstream/issues/827))

In [`encrypted/`](encrypted/) `properties.xlsx` salvata in ods con la password `pàss€1` da LibreOffice 26.8.3.1, con l'interfaccia in inglese, in tre versioni di ODF (`DefaultVersion` di `/org.openoffice.Office.Common/Save/ODF`): `blowfish.ods` (1.0/1.1), `aes256-cbc.ods` (1.4) e `argon2id.ods` (1.4 esteso, il default, un solo `encrypted-package`). Si leggono come `properties.ods` (`tests/password.rs`); le forme e i parametri sono in §9.5 della spec. `cargo xtask libreoffice fixtures` non le rigenera.

Nella stessa cartella `excel/properties.xlsx` salvata con la stessa password da `scripts/encrypted_fixtures.py`: `standard.xlsx` (cifratura Standard, AES-128) e `rc4.xls` (RC4 a 40 bit), ciò che LibreOffice 26.8.3.1 scrive da sé nei due formati.

## I nostri file cifrati ([Fase 11, 11.11 R30](https://github.com/zen-sol/cellstream/issues/827))

In [`written-encrypted/`](written-encrypted/), rifatti da `scripts/encrypted_fixtures.py` col Python di LibreOffice: `written.xlsx` e `written.ods`, scritti da cellstream (esempio `encrypted`) con la password `pàss€1`, e ciò che LibreOffice ne salva senza password nell'altro formato (`from-xlsx.ods`, `from-ods.xlsx`). La conversione headless non prende password: lo script passa da UNO, e i test (`tests/password.rs`) leggono i file senza LibreOffice. Rigenerarli cambia sale e chiavi.

## Sheet attivo ([Fase 11, 11.11 R24](https://github.com/zen-sol/cellstream/issues/827))

In [`active-sheet/`](active-sheet/), scritti da `scripts/active_sheet_probes.py` via UNO (la conversione headless non salva la vista): `active.ods` col secondo di tre Sheet attivo; `hidden-2.ods` e `hidden-3.ods`, copie cambiate a mano con lo Sheet attivo nascosto (LibreOffice non le sa salvare), ciascuna con l'xlsx che LibreOffice ne salva: apre il primo visibile dopo di lui o, se non ce n'è, quello prima. I test sono in `tests/active_sheet.rs`.

## Sheet rinominati ([Fase 12, 12.8m](https://github.com/zen-sol/cellstream/issues/889))

In [`rename-sheets/`](rename-sheets/), rifatti da `scripts/rename_sheets_probes.py` via UNO (LibreOffice 26.8.3.1): `before.ods`, la `rename-sheets.xlsx` di Excel convertita, più cinque link e il campo col nome dello Sheet; `after.ods`, lo stesso dopo aver rinominato `data` in `Dati 2027`, `end` in `Fine`, `pivots` in `it's` e `graph` in `Graph 1`. LibreOffice cambia ogni citazione, anche nei grafici, nelle pivot, nei controlli e in `settings.xml`, ma lascia i link al nome vecchio; risalvando perde i dati del grafico di `graph` e la seconda formattazione condizionale, e aggiunge `ScriptConfiguration`. I test sono in `tests/editor_ods_rename.rs`.

Il file scritto dall'`Editor` con le stesse rinomine, aperto in LibreOffice (2026-12-30, senza fixture), dà gli stessi Value, grafici, nomi e pivot di `after.ods`, e i suoi link portano allo Sheet giusto. LibreOffice segue un link allo Sheet da solo (`#Dati 2027`) senza apostrofi; se un nome definito si chiama così, va al nome.

## Sheet tolti ([Fase 12, 12.8n](https://github.com/zen-sol/cellstream/issues/889))

In [`remove-sheets/`](remove-sheets/), rifatti da `scripts/remove_sheets_probes.py` via UNO (LibreOffice 26.8.3.1): `before.ods`, la `remove-sheets.xlsx` di Excel convertita, più due convalide con l'indirizzo di base su `uno`; `after.ods`, lo stesso senza `tre` e `uno`. LibreOffice toglie i nomi locali, gli oggetti, le voci di `settings.xml` e le convalide che nessuna Cell usa più; riduce gli intervalli 3D ripetendo il nome (`[$due.A1:$due.A1]`); porta `table:base-cell-address` allo Sheet che prende il posto di quello tolto; lascia gli stili di pagina. Scrive `#REF!` nel nome `solo`, che citava solo `tre`, e Excel dichiara danneggiato quel file; quello dell'`Editor`, che toglie il nome, si apre. I test sono in `tests/editor_ods_remove.rs`.

Confrontati in LibreOffice (2026-12-30, senza fixture) i file dell'`Editor` con ciò che ha LibreOffice dopo aver tolto lo stesso Sheet, per ogni Sheet di 10 ods: stessi Value ricalcolati, Formule, grafici, pivot, convalide e filtri, salvo lo Sheet su cui si apre il file e i nomi `#REF!`. I filtri senza nome (`__Anonymous_Sheet_DB__2`) tengono il numero di prima, e LibreOffice li ritrova dal loro intervallo.

## Colore della finestra ([Fase 11, 11.11 R35](https://github.com/zen-sol/cellstream/issues/827))

In [`window-color/`](window-color/), rifatti da `scripts/window_color_probes.py`: `source.ods`, scritto a mano, con tre Cell rosse `abcd` e `cd` in uno span, e l'xlsx che LibreOffice 26.8.3.1 ne fa. A1: `fo:color` verde e genitore con `style:use-window-font-color="true"` → verde. B1: i due nello stesso stile → automatico. C1: solo il genitore → LibreOffice tiene il rosso della Cell; cellstream legge l'automatico, come eredita ODF. Il test è in `tests/ods_reader.rs`.

## Fatti

- **Larghezze delle colonne**: LibreOffice non tiene i pixel di Excel. Converte la larghezza dell'xlsx con le sue metriche e scrive `style:column-width` in pollici a 4 decimali, più larga dal 5% circa: in `column-widths-calibri11.ods` le colonne A–J da 0, 6, 12, 19, 64, 75, 114, 355, 705 e 1790 px diventano 0, 6, 13, 20, 64, 79, 121, 375, 745 e 1790 px (l'ultima oltre 255 caratteri, `19.711in`). L'oracolo delle larghezze vale quindi per gli ods di Excel, non per questi ([#357](https://github.com/zen-sol/cellstream/issues/357) 6.14).

## Oracolo del lettore ([Fase 6, 6.15](https://github.com/zen-sol/cellstream/issues/357))

`tests/ods_oracle.rs` legge ogni ods di questa cartella e la sua xlsx d'origine con la facciata e scrive in uno snapshot (`tests/snapshots/ods_oracle/`) le differenze, raggruppate per attributo; quelle del dialetto di Excel sono nel [README delle fixture di Excel](../excel/README.md). Quelle di LibreOffice:

- **Larghezze**: ogni colonna fino a `XFD` ha una larghezza (58 o 64 px quelle di default), riscalata come sopra.
- **Document Properties**: autore, autore dell'ultima modifica e azienda vuoti nell'xlsx mancano nell'ods.
- **Sheet**: `veryHidden` diventa Hidden (ods non ha un "molto nascosto", §9.3); due nomi che LibreOffice prende per uguali prendono un suffisso (`4 FIN` → `4 FIN_2` in `sheet-names`).
- **Testo**: i caratteri di controllo e `U+FFFE` spariscono (`a\0b` → `ab`), CR diventa uno spazio e CR LF un LF, `_x0041_` letterale diventa `_x005F_x0041_`; una String vuota diventa Empty.
- **Number**: 15 cifre significative (2^53 → `9007199254740990`, `2.2250738585072e-308`).
- **Date**: i seriali Excel da 1 a 59 sono un giorno prima (1900-01-01 → 1899-12-31: il giorno inesistente 1900-02-29 di Excel non c'è); in `dates-1904` i seriali negativi, che l'xlsx dà `#NUM!` (§5.1), diventano date; un Number negativo o zero con un formato data diventa una data (1896-08-12, 1899-12-30).
- **Error Value**: LibreOffice scrive il codice nel testo della cella, nella lingua della sua interfaccia: qui in inglese, quindi si legge come in Excel; con l'interfaccia in italiano scrive `#NOME?`, `#VALORE!`, `#N/D`, `#RIF!`, `#ESPANSIONE!`, che il lettore riconosce ([#800](https://github.com/zen-sol/cellstream/issues/800)). La lingua la sceglie `UILocale` del profilo, non `ooLocale`. I suoi `Err:502`, `Err:504`, `Err:509`, `Err:523`, `Err:533`, `Err:538` e `Err:539`, con `Err:508` e `Err:520`, si leggono `Other`. Anche senza ricalcolo alcuni Cached Result cambiano: `#NAME?` per le funzioni che non conosce e per la costante `#REF!`, `#VALUE!` per alcuni `#SPILL!` e `#CALC!`, `Err:509` per un operatore mancante.
- **Formule**: Bool ed Error Value costanti hanno `table:formula` (`=TRUE()`, `=#N/A`), `FALSE` è `FALSE()`; i nomi e le funzioni che LibreOffice non conosce sono in minuscolo (`=myname+1`, `=_xlfn.myfunction(1)`); `'Altro foglio'!#REF!` diventa `#REF!`; le tabelle dati sono `MULTIPLE.OPERATIONS(…)`, dove l'xlsx ha solo `has_formula`; i nomi di funzione moderni hanno i nomi di LibreOffice (`COM.MICROSOFT.*`, sopra nel README di Excel).
- **Number Format**: niente `\` davanti a spazi e trattini, `mmmmm` è `mmm`, `?` diventa `#` o sparisce, alcune lingue cambiano (`[$-1010409]` → `[$-409]`, `[$-F800]` → senza lingua); `[DBNum1]` e `ggge` non arrivano (General), `[$]0.00` diventa `0.00`.
- **Condizioni**: un formato con una sezione di Number e una di testo (`0.00;@`, `yyyy;@`) ha `value()<=1.7976931348623157E+308`, e si legge `[<=1.7976931348623157E+308]0.00;@`; anche `[>100]…;@` diventa così, senza la condizione. Excel 16.0.20625 rifiuta un xlsx con quel formato: nelle condizioni accetta fino a `9.99E+307`, non `1E+308`.
- **Cell vuote con uno stile**: LibreOffice può spostare lo stile sul `table:default-cell-style-name` della colonna e lasciare le Cell senza uno stile proprio, che si leggono come non scritte (il secondo Sheet di `compact-records-resaved`).
- **Style**: LibreOffice scrive esplicitamente i valori neutri (`fo:font-weight="normal"`, `style:text-align-source="value-type"`, `style:rotation-angle="0"`, `style:shrink-to-fit="false"`, `style:direction="ltr"`), che si leggono `None`, come nell'xlsx ([#392](https://github.com/zen-sol/cellstream/issues/392)); ogni bordo ha il suo colore; `centerContinuous` diventa `Center`; la protezione è un attributo solo, come in Excel; la dimensione 10,3 è `10.3000001907349pt`; il pattern fuori perimetro diventa un riempimento grigio e i colori di tema con tinta differiscono di 1–2 per canale.
- **Data style**: LibreOffice mette alcuni data style (`N2` = `0.00`) negli `office:automatic-styles` di `styles.xml` e li cita da `content.xml`; si leggono (§9.3, decisione dell'utente in 6.15).
- **A capo**: lo `style:default-style` di LibreOffice ha `fo:wrap-option="wrap"`, che non conta (§9.3, decisione dell'utente in 6.15); `wrap_text` è `Some(true)` dove l'xlsx lo dice e sulle celle giustificate in verticale (`justify` e `distributed`, dove l'xlsx non lo dice), `Some(false)` dove LibreOffice scrive `no-wrap`.

## Oracolo dei nomi di funzione ([Fase 6, 6.18](https://github.com/zen-sol/cellstream/issues/357))

In [`written/`](written/) i file scritti da cellstream, non da Excel: `written-function-names.ods` e `written-formulas.ods` hanno ogni Formula delle fixture di Excel `function-names` e `formulas`, rilette dall'xlsx e scritte senza Cached Result da `ods::Writer`; `written-*.xlsx` sono gli stessi ods convertiti in xlsx da LibreOffice. Stanno in una sottocartella perché l'oracolo del lettore prende ogni ods di questa cartella come conversione di un xlsx di Excel.

```sh
CELLSTREAM_SOFFICE="C:/Program Files/LibreOffice/program/soffice.exe" cargo xtask libreoffice written-formulas
python -I scripts/ods_function_names.py --libreoffice > crates/cellstream/tests/files/libreoffice/written/formulas-dump.txt
```

Il dump mette accanto, Cell per Cell, l'`<f>` di Excel, il `table:formula` di cellstream e l'`<f>` di LibreOffice; il test `ods_text_is_read_by_libreoffice` (`src/formula/tests.rs`) controlla che il `table:formula` sia ancora quello che l'emettitore scrive (altrimenti si rigenera) e che LibreOffice chiami le funzioni di Excel, tranne quelle elencate nel test (spec §9.3). Generato il 2026-11-30 con LibreOffice 26.8.3.1:

- 452 Formule su 522 di `function-names` e tutte quelle di `formulas` chiamano le stesse funzioni, a parte `TRUE()` e `FALSE()` al posto delle costanti (decisione 6.5);
- 36 funzioni nuove tornano col nome vecchio che OpenFormula dà a entrambe, come le scrive anche Excel (`NORM.DIST` → `NORMDIST`, `STDEV.S` → `STDEV`, `DBCS` → `JIS`); `BINOM.DIST.RANGE` LibreOffice la riconosce ma nel suo xlsx la chiama `B`;
- 31 funzioni LibreOffice non le ha (`LAMBDA`, `MAP`, `REDUCE`, `CUBE*`, `THAI*`, `RTD`, `PHONETIC`…): restano un nome sconosciuto, `com.microsoft.map`, come quando converte l'xlsx di Excel;
- `BETADIST` a 3 argomenti, `HYPGEOMDIST` a 4 e `LOGNORMDIST` a 3, le funzioni vecchie, LibreOffice le ha col nome nudo, che OpenFormula dà alle funzioni nuove (`HYPGEOM.DIST` a 5 argomenti è `HYPGEOMDIST`); cellstream scrive `COM.MICROSOFT.BETADIST`, come Excel, e LibreOffice non lo riconosce (decisione dell'utente, 6.18).

## Le prove `ods-probes` ([#792](https://github.com/zen-sol/cellstream/issues/792) 10.2a)

In `written/`, `ods-probes.xlsx` e `ods-probes.ods` sono l'ods scritto a mano da `scripts/ods_probes.py`, lo stesso che Excel apre per la sua fixture `ods-probes`, aperto e salvato da LibreOffice 26.8.3.1 il 2026-12-23, col profilo di `cargo xtask libreoffice fixtures`. I fatti, accanto a quelli di Excel, sono nel [README di Excel](../excel/README.md). Il test `ods_probes_as_excel_and_libreoffice_read_them` (`tests/ods_oracle.rs`) fissa, etichetta per etichetta, ciò che cellstream legge dai due file salvati qui e dall'xlsx di Excel. L'ods è stato salvato con l'interfaccia in italiano: gli Error Value localizzati si riconoscono ([#800](https://github.com/zen-sol/cellstream/issues/800), [Fase 11, 11.2b](https://github.com/zen-sol/cellstream/issues/827)). Dalla radice del repo, in Git Bash:

```sh
python -I scripts/ods_probes.py target/ods-probes.ods
for format in xlsx ods; do
  "$CELLSTREAM_SOFFICE" "-env:UserInstallation=file:///$(pwd -W)/target/libreoffice-fixtures/profile" --headless     --convert-to $format --outdir crates/cellstream/tests/files/libreoffice/written target/ods-probes.ods
done
```

## Oracolo del writer ([Fase 6, 6.20](https://github.com/zen-sol/cellstream/issues/357))

Il test `libreoffice_reads_what_the_writer_wrote` (`tests/ods_oracle.rs`), solo con `CELLSTREAM_SOFFICE`, scrive un ods con `ods::Writer`, lo fa aprire a LibreOffice con un profilo proprio in `target/tmp/ods-oracle/` (en-US, ricalcolo di ogni ods all'apertura, `ODFRecalcMode` 0), lo converte in xlsx e mette nello snapshot le differenze fra i fatti dell'ods e dell'xlsx, entrambi letti da cellstream. Le Formule si scrivono con un Cached Result sbagliato, così la differenza mostra il risultato di LibreOffice. Il notturno lo lancia su Linux con la stessa versione (`nightly.yml`), e gli snapshot sono gli stessi. Con LibreOffice 26.8.3.1 su Windows (2026-12-23):

```sh
CELLSTREAM_SOFFICE="C:/Program Files/LibreOffice/program/soffice.exe" cargo test -p cellstream --test all ods_oracle::libreoffice_reads
```

- **Formule**: LibreOffice le ricalcola tutte e dà il risultato atteso (riferimenti a un altro Sheet, array, intersezione, unione, colonne intere, risultato String, vuoto, errore, data); le rilegge con lo stesso testo. Un Bool concatenato diventa `0` (`FALSE&"-"`, dove Excel dà `FALSE-`) e un confronto dà un Number con il formato `"TRUE";"TRUE";"FALSE"`: semantica di LibreOffice, non del writer.
- **Formule matrice**: lo Sheet `Arrays` (classiche e dinamiche, di una Cell e di più) torna con gli stessi intervalli, e LibreOffice ricalcola ogni Cached Result sbagliato come Excel.
- **Value**: i 7 Error Value, le Duration, le String con spazi, a capo e `_x0041_` si rileggono uguali. Un Number torna a 15 cifre significative (come in 6.16); nell'xlsx una data prima del 1900 diventa un Number negativo, un DateTime del 1899-12-30 un Number sotto 1, e i microsecondi perdono un'unità nel seriale.
- **Number Format**: LibreOffice esporta i Bool come Number con `"TRUE";"TRUE";"FALSE"`, la data risultato di una Formula con `mm/dd/yy`, un DateTime senza Number Format (`m/d/yyyy h:mm`) con `mm/dd/yyyy hh:mm AM/PM`, `[Red]` come `[RED]` e i caratteri letterali con `\` davanti (`000\-000`, `yyyy\-mm\-dd`, `d\ mmmm\ yyyy`); una String su più righe prende `wrap_text`. Nell'xlsx `hh:mm AM/PM` è un formato solo di ore, e il DateTime si rilegge Duration (§5.1). Il secondo snapshot, `formats_as_shown`, è il csv dello Sheet `Formats` con i Value come mostrati: i 22 Number Format danno il testo di Excel, tranne `[$€-410] #,##0.00`, che LibreOffice mostra coi separatori italiani (`€ 1.234,50`) perché il data style ha `number:language="it"`, come lo scrive Excel.
- **Style**: carattere, dimensione, grassetto, corsivo, sottolineato, barrato, colori, riempimento, allineamenti, a capo, riduzione, rotazione e testo verticale si rileggono uguali. Le differenze: il font `Arial` è il default dell'xlsx di LibreOffice e sparisce, come l'allineamento `Bottom`; i bordi scritti con le misure di §5.3 si rileggono uguali, `Hair` compreso, tranne `Double` (`2.49pt double`), che diventa `thin`: per LibreOffice nessuna forma di ODF 1.4 è doppia. La parola chiave `thin`, che cellstream non scrive più, per LibreOffice è una linea capillare ([#416](https://github.com/zen-sol/cellstream/issues/416)), anche nell'ods di Excel.
- **Document Properties**: le otto, con `&`, `<`, una lettera accentata e un a capo, si rileggono uguali, e così categoria, responsabile, azienda e stato: LibreOffice converte nei due sensi le `meta:user-defined` `OOXMLCorePropertyCategory`, `Manager`, `Company` e `OOXMLCorePropertyContentStatus` ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.4b); una di nome `Category` o `ContentStatus` nell'xlsx resta personalizzata.
- **Unioni**: si rileggono uguali quelle sulle righe scritte, sulle righe non scritte (anche con l'ancora in una riga non scritta) e oltre l'ultima riga; il Value scritto in una Cell coperta resta nell'xlsx.
- **Larghezze**: LibreOffice tiene esatti i cm che scriviamo (risalvando in ods, `3.83645833333333cm` diventa `1.5102in`), ma nel suo xlsx li converte in caratteri con le sue metriche, e i pixel tornano più stretti del 5,5% circa (145 → 137, 1790 → 1693); la colonna nascosta e quella larga quanto il default si rileggono uguali.

## Riquadri bloccati ([Fase 11, 11.11 R25](https://github.com/zen-sol/cellstream/issues/827))

In [`frozen-panes/`](frozen-panes/), rifatti da `scripts/frozen_panes_probes.py libreoffice` col Python di LibreOffice: `written.ods`, scritto da cellstream (esempio `frozen_panes`), e l'xlsx che LibreOffice ne salva, con gli stessi riquadri. I test sono in `tests/frozen_panes.rs`.

## Orientamento di stampa ([Fase 11, 11.11 R26](https://github.com/zen-sol/cellstream/issues/827))

`page-orientation.ods` è la conversione dell'xlsx di Excel: allo Sheet che non dice l'orientamento LibreOffice scrive `portrait`. In [`page-orientation/`](page-orientation/), rifatti da `scripts/page_orientation_probes.py`: `written.ods`, orizzontale, scritto da cellstream (esempio `page_orientation`), `without-size.ods`, lo stesso senza `fo:page-width` e `fo:page-height`, il PDF che LibreOffice 26.8.3.1 stampa di ciascuno e in `log.json` le misure delle pagine in punti: senza le misure la pagina orizzontale esce in verticale.

## Parametri facoltativi ([Fase 11, 11.11 R32](https://github.com/zen-sol/cellstream/issues/827))

`optional-parameters.ods` è la conversione dell'xlsx di Excel: LibreOffice scrive `_xlfn.lambda` e `_xlfn.isomitted` in minuscolo e tiene `_xlop.`. Si leggono le Formule di `LET` e `MAP`; le chiamate immediate delle altre righe danno `None` (§9.3).

## Paragrafo vuoto e Cached Result ([Fase 11, 11.11 R29](https://github.com/zen-sol/cellstream/issues/827))

In [`empty-paragraph/`](empty-paragraph/), rifatti da `scripts/empty_paragraph_probes.py`: `source.ods`, scritto a mano, con `="a"` e `zz` in cache tre volte (col testo, senza paragrafo, con `<text:p/>` vuoto), e l'xlsx che LibreOffice 26.8.3.1 ne fa con `ODFRecalcMode` "mai": `zz`, `zz`, `a`. Col paragrafo vuoto scarta il Cached Result e ricalcola, ciò che §9.3 evita allo zero. La prova usa una String perché le Formule numeriche, Bool e di durata di un ods le ricalcola comunque (provati i modi 0, 1 e 2: `=1+1` con 99 in cache dà sempre 2).

## Nomi e codici per lingua ([Fase 11, 11.11 R33](https://github.com/zen-sol/cellstream/issues/827))

`add-in-names-by-language.txt` (lingua, nome inglese, nome localizzato delle 93 funzioni dell'Analysis ToolPak) e `error-codes-by-language.txt` (lingua, codice inglese, codice localizzato degli Error Value che LibreOffice traduce), separati da tab, per 29 lingue: li rifà `python -I scripts/language_probes.py SOFFICE` da LibreOffice 26.8.3.1 (il nome con `FORMULA()`, il codice dal testo della Cell). Li leggono per intero i test di `xls/add_in_names.rs` e di `ods/error_codes.rs`; i 13 nomi che sono solo di LibreOffice (`INT.EFFETTIVO`, `LAUFZEIT`…) stanno nel test come eccezioni.

## Codici d'errore localizzati ([#800](https://github.com/zen-sol/cellstream/issues/800))

`written/localized-errors-de.ods` è un fods con una costante d'errore per riga (`of:=10^1000`, `#NUM!`, `#NULL!`, `#N/A`, `#REF!`, `#NAME?`, `#VALUE!`, `#DIV/0!`, `#SPILL!`, `#CALC!`, `#GETTING_DATA` e altre), convertito da LibreOffice 26.8.3.1 con `UILocale` `de`. Lo stesso giro in 29 lingue ha dato la tabella di `ods/error_codes.rs`: LibreOffice traduce quei primi nove (non `#CALC!` e i successivi, che per lui sono `#NAME?`). Serve l'MSI completo, estratto con `msiexec /a`: un'installazione senza i pacchetti delle lingue scrive quella del sistema.
