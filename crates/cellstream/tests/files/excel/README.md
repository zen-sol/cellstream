# Fixture salvate da Excel desktop

File di riferimento **salvati da Excel desktop** (Microsoft 365), usati come input dei test di lettura e come termine di paragone per i writer. Sono file, non codice: nessun sorgente di altre implementazioni è coinvolto ([ADR 0001](../../../../../docs/adr/0001-clean-room-implementation.md)).

Origine: [Raccolta dei file di riferimento da Excel desktop](https://github.com/zen-sol/cellstream/issues/46). La licenza di Excel desktop scade l'8 marzo 2027: tutto ciò che richiede Excel desktop va chiuso entro il **22 febbraio 2027**. Dopo restano Excel per il web e l'issue RC ([Strategia di test della v1](https://github.com/zen-sol/cellstream/issues/17)).

## Come si rigenerano

I file li produce [`make-fixtures.ps1`](make-fixtures.ps1), che pilota Excel via COM: digita in Excel ciò che digiterebbe una persona e salva con **Salva con nome**. Lo script è in PowerShell e non in `xtask` perché, per sua natura, richiede Windows ed Excel.

Prima di lanciarlo:

1. **Ridimensionamento dello schermo**: Excel misura la Maximum Digit Width ai DPI dello schermo, quindi le larghezze valgono solo al 100% (96 DPI). Lo script porta da solo lo schermo al 100% con un'API non documentata di Windows (`SPI_SETLOGICALDPIOVERRIDE`) e alla fine ripristina il valore originale, anche se fallisce. Prima di generare verifica che in Excel una colonna da 8,43 con Calibri 11 misuri 64 px; se non è così si ferma. In quel caso: Impostazioni > Schermo > Ridimensionamento al 100%, disconnettersi, rientrare e rilanciare.
2. Per `macro.xlsm`: Excel > File > Opzioni > Centro protezione > Impostazioni Centro protezione > Impostazioni macro > **Considera attendibile l'accesso al modello a oggetti dei progetti VBA**. Senza, lo script salta solo quel file. A fine generazione l'opzione va tolta.
3. Excel chiuso.

```powershell
powershell -ExecutionPolicy Bypass -File crates\cellstream\tests\files\excel\make-fixtures.ps1
# oppure solo alcune fixture:
powershell -ExecutionPolicy Bypass -File crates\cellstream\tests\files\excel\make-fixtures.ps1 -Only values,styles
```

Lo script scrive `generation-log.json`: build e lingua di Excel, separatori, DPI e la tabella delle larghezze misurate. Il log si committa con i file. Rigenerare cambia i byte (Excel registra date e versioni): si rigenera solo quando serve una fixture nuova, mai per abitudine.

## Le fixture

Ogni cartella di lavoro si costruisce in xlsx e poi si salva negli altri formati. "Salvato da Excel" vale anche per ods e csv: sono il dialetto che produce Excel, diverso da quello di LibreOffice.

| Fixture | Formati | Cosa contiene | A cosa serve |
|---|---|---|---|
| `values` | xlsx, xls, ods, csv (`-local`: separatore di elenco di Windows, ANSI; `-utf8`: CSV UTF-8) | String (non ASCII, emoji, a capo, spazi ai bordi, 32.767 caratteri, `'00123`, numero in formato testo), Number (0,1, 1E308, subnormale, 2^53+1), Bool, i 7 Error Value, Date, DateTime, ora, durata `[h]:mm:ss` oltre 24 ore, Cell vuota con Style, Rich Text | Modello dei valori, Type Inference, dialetto csv di Excel |
| `dates-1900`, `dates-1904` | xlsx, xls | Le stesse date nei due Date System, come Formula e come costante; seriale 60 (il 29/02/1900 fantasma); data precedente al 1900 come testo | Date System |
| `formulas` | xlsx, xls, ods | Formule semplici e tra Sheet, una digitata in italiano (`SOMMA`), `_xlfn.` (`CONCAT`, `XLOOKUP`, che in xls diventano `#NAME?`), percentuale, intersezione, unione, condivise (`D1:D5`), matrice CSE (`E1:E5`), matrice dinamica (`SEQUENCE`), risultati String/Bool/Error | Canonical Formula Syntax, formule condivise e matrici, Cached Result |
| `styles` | xlsx, xls, ods | Tutto il nucleo comune: font, tinta unita (RGB, tema con tinta, indicizzato), un pattern fuori perimetro, i 13 stili di bordo più nessuno, bordi diversi per lato, 8 + 5 allineamenti, a capo, riduci per adattare, rotazioni, protezione, Number Format predefiniti e personalizzati (€, data italiana `[$-410]`, sezioni, frazione, tempo trascorso) | Perimetro degli Style e traduzione dei Number Format |
| `merged` | xlsx, xls, ods | Unioni orizzontali, verticali, rettangolari e una molto grande (`A10:Z2000`) | Celle unite |
| `column-widths-calibri11` | xlsx, ods | Font Normal Calibri 11 (il nostro per xlsx); larghezze 0, 0,5, 1, 2, 8,43, 10, 15,5, 50, 100, 255 | Formula di ECMA §18.3.1.13, regola `MOD 8` |
| `column-widths-arial10` | xls, xlsx | Stesse larghezze con Arial 10 (il nostro per xls) | Padding di `coldx` |
| `column-widths-aptosnarrow11` | xlsx | Stesse larghezze con Aptos Narrow 11, il default di Microsoft 365 | MDW di Aptos |
| `properties` | xlsx, xls, ods | Titolo, oggetto, parole chiave, descrizione con è, €, 日本語, emoji e a capo; le date le imposta Excel. Autore e autore dell'ultima modifica restano vuoti: lo script attiva "rimuovi informazioni personali" per non pubblicare il nome dell'account Office | Document Properties, CodePage che usa Excel in xls |
| `sheets` | xlsx, xls | Sheet con spazi e non ASCII nel nome, vuoto, nascosto, molto nascosto; Cell agli angoli (`XFD1048576` in xlsx, `IV65536` in xls) | Elenco e selezione degli Sheet, limiti |
| `protection-encrypted` | xlsx, xls | Password di apertura `cellstream` | La v1 li riconosce e li rifiuta con un errore chiaro |
| `protection-sheet` | xlsx, xls | Sheet protetto (password `cellstream`), file non cifrato | Si legge normalmente |
| `macro` | xlsm | Una macro banale in un modulo | Il lettore ignora `vbaProject.bin` |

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

### Dialetto csv di Excel (impostazioni italiane)

- Separatore = separatore di elenco di Windows (`;`), **anche con "CSV UTF-8"**, che aggiunge il BOM. La variante "CSV (delimitato da separatore di elenco)" è in cp1252 e sostituisce con `?` i caratteri che non ci stanno.
- Righe terminate da CRLF, a capo dentro un campo come LF da solo; virgolette solo se servono; CRLF anche dopo l'ultima riga.
- Excel scrive il **testo mostrato a schermo**, non il valore: decimali con la virgola (`-7,25`), `General` con al massimo 5 cifre significative in notazione scientifica (`9,0072E+15`, `2,2251E-308`: perdita di dati), `VERO`/`FALSO`, Error Value localizzati (`#VALORE!`, `#N/D`), date e ore formattate (`21/01/2025`, `36:00:00`). L'apostrofo di `'00123` sparisce.

## Checklist di apertura dell'output di cellstream

Si esegue in Excel desktop **durante l'implementazione**, appena un writer produce il formato, e comunque entro il 22 febbraio 2027. Nell'ordine di implementazione, le parti rischiose vengono prima: il writer CFB con `SummaryInformation` in CodePage 65001, poi le larghezze in xlsx e xls. Ciò che non è pronto per quella data passa a Excel per il web e all'issue RC.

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
