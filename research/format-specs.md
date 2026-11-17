# Specifiche pubbliche dei File Format e loro termini legali

Risposta alla issue #2. Ricerca svolta il 2026-11-17 solo su fonti primarie (siti di Microsoft Open Specifications, Ecma, OASIS e RFC Editor, più i PDF e l'HTML delle specifiche). Come richiesto dall'ADR 0001, non è stato letto codice sorgente di altre implementazioni.

## In breve

| File Format | Specifica da seguire | Versione / edizione | Dove | Brevetti | Copyright del testo |
|---|---|---|---|---|---|
| xlsx | ECMA-376 Parti 1–4 (= ISO/IEC 29500:2016), più [MS-OI29500] e [MS-XLSX] come note sul comportamento di Excel | 5ª edizione (Parte 1 dic. 2016, Parte 2 dic. 2021, Parte 3 dic. 2015, Parte 4 dic. 2016) | [ecma-international.org/…/ecma-376](https://ecma-international.org/publications-and-standards/standards/ecma-376/) (gratuita) | Microsoft OSP (Office Open XML Ecma-376 / ISO/IEC 29500) | Ecma: scaricabile gratis, l'implementazione è un uso consentito |
| xls (BIFF8) | [MS-XLS] | Rev. 12.2, 19/08/2025 | [learn.microsoft.com/…/ms-xls](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/cd03cb5f-ca02-4934-a391-bb674cb8aa06) | Microsoft OSP ([MS-XLS] è in elenco) | Avviso IPR di Microsoft: si può copiare per implementare |
| xls (contenitore) | [MS-CFB] | Rev. 13.0, 26/10/2026 | [learn.microsoft.com/…/ms-cfb](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/53989ce4-7b05-4f8d-829b-d08d6148375b) | Microsoft OSP ([MS-CFB] è in elenco) | Come sopra |
| ods | OASIS OpenDocument v1.4 (Parti 1–4) | OASIS Standard, 06/10/2025 | [oasis-open.org/…/v1.4](https://www.oasis-open.org/standard/open-document-format-for-office-applications-opendocument-version-1-4/) | OASIS IPR mode "RF on Limited Terms", più l'OSP di Microsoft fino a ODF 1.3 | Avviso OASIS: si possono fare lavori che "assist in its implementation" |
| csv | RFC 4180 (aggiornata da RFC 7111) | Ottobre 2005, Informational | [rfc-editor.org/info/rfc4180](https://www.rfc-editor.org/info/rfc4180) | Nessun problema noto | BCP 78 (IETF) |

Nessun File Format pone ostacoli legali a un'implementazione clean-room open source. Il vincolo vero è tecnico: tutti i formati tranne il csv hanno almeno una struttura che obbliga a tenere stato in memoria o a usare l'accesso casuale. L'xls in Streaming Write è il caso più duro (vedi §6).

---

## 1. xlsx: ECMA-376 / ISO/IEC 29500

### Versione e dove si trova

- **ECMA-376 5ª edizione**: Parte 1 "Fundamentals and Markup Language Reference" (dicembre 2016), Parte 2 "Open Packaging Conventions" (dicembre 2021), Parte 3 "Markup Compatibility and Extensibility" (dicembre 2015), Parte 4 "Transitional Migration Features" (dicembre 2016). Download diretti, senza registrazione: [Parte 1](https://ecma-international.org/wp-content/uploads/ECMA-376-1_5th_edition_december_2016.zip), [Parte 2](https://ecma-international.org/wp-content/uploads/ECMA-376-2_5th_edition_december_2021.zip), [Parte 3](https://ecma-international.org/wp-content/uploads/ECMA-376-3_5th_edition_december_2015.zip), [Parte 4](https://ecma-international.org/wp-content/uploads/ECMA-376-4_5th_edition_december_2016.zip).
- Il PDF della Parte 1 dichiara: *"Changes from the 4th edition were made to align this 5th edition Standard with ISO/IEC 29500:2016."* Conviene quindi usare la versione Ecma, gratuita e allineata, invece della versione ISO. Il sito ITTF di ISO con gli standard gratuiti [risulta chiuso](https://standards.iso.org/ittf/PubliclyAvailableStandards/index.html) e la pagina ISO non è stata raggiungibile (403), quindi l'accesso gratuito via ISO non è verificato.
- **Strict e Transitional.** La Parte 1 definisce lo schema Strict (namespace `http://purl.oclc.org/ooxml/spreadsheetml/main`). Le funzioni "Transitional", quelle che Excel scrive di solito (namespace `http://schemas.openxmlformats.org/spreadsheetml/2006/main`), stanno nella **Parte 4**. Un lettore deve accettare entrambi i namespace, quindi la Parte 4 è indispensabile.
- **Note di Microsoft sul comportamento di Excel** (non normative per lo standard, ma utili per l'interoperabilità):
  - [MS-OI29500] "Office Implementation Information for ISO/IEC 29500", rev. 25.0 del 18/08/2026: [pagina](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-oi29500/1fd4a662-8623-49c0-82f0-18fa91b413b8). Descrive dove Excel si discosta dallo standard o lo estende.
  - [MS-XLSX] "Excel (.xlsx) Extensions to the Office Open XML SpreadsheetML File Format", rev. 30.0 del 16/10/2026: [pagina](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-xlsx/2c5dee00-eff2-4b22-92b6-0738acd4475e). Riguarda gli elementi `extLst` di Excel 2010+, che la v1 può ignorare in lettura.

### Termini legali

- **Brevetti.** L'[Open Specification Promise](https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/1c24c7c8-28b0-4ce1-a47d-95fe1ff504bc) (pubblicata nel 2006, rivista il 24/02/2023) elenca tra le specifiche coperte "Office Open XML 1.0 - Ecma-376", "Office Open XML ISO/IEC 29500:2008" e "…:2012". Aggiunge: *"As long as Microsoft participates in their revision process to completion, Microsoft irrevocably commits to apply the Open Specification Promise to future versions"*. L'edizione 2016 non compare per nome tra i formati, ma ricade sotto quell'impegno sulle versioni future, ed "ISO/IEC 29500:2016" compare tra le Implementer Notes coperte. Testo della promessa: *"Microsoft irrevocably promises not to assert any Microsoft Necessary Claims against you for making, using, selling, offering for sale, importing or distributing any implementation to the extent it conforms to a Covered Specification"*.
- **Le [FAQ dell'OSP](https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/03347966-f8ff-4d53-a05e-63419d4132e2)** chiariscono quattro punti che ci riguardano direttamente:
  - non si firma nulla (*"No one needs to sign anything or even reference anything"*);
  - un'implementazione **parziale** è coperta (*"The OSP applies whether you have a full or partial implementation"*);
  - il codice open source, GPL inclusa, è coperto;
  - unica clausola di sospensione: la promessa decade verso chi avvia una causa brevettuale contro un'implementazione Microsoft della stessa specifica.
- **Copyright del testo.** La [Ecma text copyright policy](https://www.ecma-international.org/policies/by-ipr/ecma-text-copyright-policy) rende gli standard scaricabili *"free of charge"* e consente lavori derivati che usano la specifica *"in standard conformant products by implementing … the functionality therein"*. Gli schemi XSD allegati si possono quindi usare per generare o validare.

### Capitoli necessari per la v1

Numerazione verificata sul PDF della Parte 1, 5ª edizione.

| Funzione v1 | Parte 1 | Note |
|---|---|---|
| Struttura delle parti SpreadsheetML | §12.3 (in particolare §12.3.15 Shared String Table Part, §12.3.20 Styles Part, §12.3.23 Workbook Part, §12.3.24 Worksheet Part) | Relazioni e content type delle parti |
| Elenco dei Sheet, sistema di date | §18.2 Workbook: §18.2.19 `sheet`, §18.2.20 `sheets`, §18.2.27 `workbook`, §18.2.28 `workbookPr` (attributo `date1904`), §18.2.2 `calcPr` | |
| Valori delle Cell | §18.3.1 Worksheets: §18.3.1.4 `c`, §18.3.1.73 `row`, §18.3.1.80 `sheetData`, §18.3.1.96 `v`, §18.3.1.53 `is` (stringa inline), §18.3.1.35 `dimension` | `t="s"` (indice nella SST), `t="inlineStr"`, `t="n"`, `t="b"`, `t="e"`, `t="str"` |
| Celle unite | §18.3.1.54 `mergeCell`, §18.3.1.55 `mergeCells` | |
| Larghezza delle colonne | §18.3.1.13 `col`, §18.3.1.17 `cols` | Larghezza misurata in "caratteri della cifra più larga" del font Normal (vedi sotto) |
| Formule come testo e valore calcolato | §18.3.1.40 `f` (incluse le formule `shared`); §18.17 Formulas (sintassi §18.17.2, errori §18.17.3) | Il valore calcolato è il `v` accanto a `f` |
| Date | §18.17.4 Dates and Times (§18.17.4.1–3) | Sistema 1900 "backward compatibility" e sistema 1904 |
| Shared String Table | §18.4: §18.4.8 `si`, §18.4.9 `sst` | |
| Style di base e Number Format | §18.8 Styles: §18.8.39 `styleSheet`, §18.8.10 `cellXfs`, §18.8.45 `xf`, §18.8.30 `numFmt` (con la tabella dei Number Format predefiniti, ID 0–49), §18.8.31 `numFmts`; più `fonts`, `fills` e `borders` nello stesso capitolo | |
| Package ZIP | Parte 2: §6 (modello astratto, part name, relazioni), §7.3 (mappatura su ZIP), Annex B (vincoli sulle funzioni ZIP: data descriptor, Zip64), Annex F.2.3–F.2.4 (streaming) | |

Dettagli rilevanti trovati nel testo:

- **Larghezza delle colonne (§18.3.1.13).** La larghezza è *"measured as the number of characters of the maximum digit width of the numbers 0, 1, 2, ..., 9 as rendered in the normal style's font"*, con la formula `width = Truncate([{chars} * {MDW} + {5 px}] / {MDW} * 256) / 256`. Per convertire fedelmente in unità assolute, come richiede ods (vedi §3), servono quindi le metriche del font. Senza un motore di rendering dei font si deve ricorrere a un'approssimazione.
- **Number Format predefiniti (§18.8.30).** *"Some of these Ids can be interpreted differently, depending on the UI language"*: il formato 14 (`mm-dd-yy`) e altri dipendono dalla lingua. Per capire se una Cell numerica contiene una data bisogna risolvere il Number Format dello Style della Cell.
- **Formule condivise (§18.3.1.40).** Solo la cella master contiene il testo della formula. Le altre celle del gruppo hanno soltanto `t="shared" si="N"`, e la loro formula *"should be based on the cell's relative location to the master formula"*. Per restituire "la formula come testo" per ogni Cell occorre quindi tenere in memoria le formule master e spostarne i riferimenti relativi, cioè serve almeno un tokenizer delle formule.

### Strutture che impongono stato durante lo streaming (xlsx)

1. **ZIP: central directory e ordine delle parti.** La Parte 2 non impone alcun ordine alle parti nel package. L'edizione 2021 dichiara: *"Requirements around streaming consumption have been dropped"* (introduzione e Annex F.2.3), e si limita a *raccomandare* che `[Content_Types].xml` usi elementi Override vicini alle parti. La central directory sta in fondo al file e le local header possono usare i data descriptor (bit 3, Annex B), quindi una Streaming Read affidabile richiede un input con accesso casuale (seek) o il salvataggio dell'input su disco. `xl/sharedStrings.xml` e `xl/styles.xml` possono trovarsi nel ZIP *dopo* il foglio che li usa.
2. **Shared String Table (§18.4).** In lettura, le Cell `t="s"` contengono un indice nella SST, che è globale al Workbook e può avere dimensione arbitraria. Bisogna tenerla tutta in memoria oppure costruirne un indice su disco. In scrittura la SST si può evitare del tutto con `t="inlineStr"` (§18.3.1.53), mantenendo la memoria costante. Il prezzo è un file più grande e una deduplicazione che Excel rifà all'apertura.
3. **Styles (§18.8).** In lettura bisogna caricare `cellXfs` e `numFmts` prima dei fogli per distinguere le date dai numeri; la dimensione è piccola e limitata. In scrittura `styles.xml` elenca tutti gli Style usati. Se lo si scrive dopo i fogli (l'ordine nel ZIP è libero) basta tenere in memoria l'insieme deduplicato degli Style, che è limitato dagli Style distinti e non dal numero di righe.
4. **Ordine degli elementi in `CT_Worksheet`** (schema, Parte 1 Annex A): `sheetPr`, `dimension`, `sheetViews`, `sheetFormatPr`, **`cols`**, **`sheetData`**, …, **`mergeCells`**, … In scrittura le larghezze delle colonne vanno quindi dichiarate *prima* della prima riga. Le celle unite vanno *dopo* tutte le righe: vanno accumulate in memoria (memoria proporzionale al numero di merge, non di righe). `dimension` precede `sheetData`: se la si vuole scrivere, va calcolata in anticipo o patchata. È facoltativa (`minOccurs="0"`).
5. **Formule condivise:** vedi sopra, bisogna tenere le formule master per ogni gruppo `si`.

---

## 2. xls: [MS-XLS] (BIFF8) e [MS-CFB]

### Versione e dove si trova

- **[MS-XLS] Excel Binary File Format (.xls) Structure**, rev. 12.2 del 19/08/2025: [pagina](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/cd03cb5f-ca02-4934-a391-bb674cb8aa06), [PDF](https://officeprotocoldocs-f5hpbjgea6b8gneq.b02.azurefd.net/files/MS-XLS/%5bMS-XLS%5d.pdf). Copre il formato usato da Excel 97–2003. Le revisioni precedenti sono tutte archiviate sulla stessa pagina; conviene fissare la 12.2 e seguire il [feed RSS](https://officeprotocoldocs-f5hpbjgea6b8gneq.b02.azurefd.net/files/MS-XLS/%5bMS-XLS%5d.rss).
- **[MS-CFB] Compound File Binary File Format**, rev. 13.0 del 26/10/2026, una revisione *Major* uscita tre settimane fa: [pagina](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/53989ce4-7b05-4f8d-829b-d08d6148375b). La precedente era la 12.0 del 2024. Conviene controllare il diff quando sarà pubblicato.
- **Dipendenza implicita:** [MS-OSHARED] (Office Common Data Types). [MS-XLS] vi rimanda per `FilePointer` (§2.2.1.5), che è usato proprio da `BoundSheet8.lbPlyPos` e `Index.rgibRw`.

### Termini legali

- [MS-XLS] e [MS-CFB] compaiono **per nome** nell'elenco delle specifiche coperte dall'[OSP](https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/1c24c7c8-28b0-4ce1-a47d-95fe1ff504bc): sezioni "Office Binary File Formats … First Published June 30, 2008" e "Windows Compound Formats".
- Copyright dall'"Intellectual Property Rights Notice for Open Specifications Documentation", presente su ogni pagina: *"you can make copies of it in order to develop implementations of the technologies that are described in this documentation and can distribute portions of it in your implementations"*. Inoltre *"No Trade Secrets"*. Gli schemi e gli esempi di codice della documentazione si possono redistribuire, anche modificati.
- L'avviso ricorda che Microsoft *"has patents that might cover your implementations"*. La copertura viene dall'OSP, non dall'avviso stesso. Per [MS-XLS] e [MS-CFB] la copertura è esplicita.

### Capitoli necessari per la v1

I link puntano alle pagine di [MS-XLS] su Microsoft Learn.

| Funzione v1 | Sezioni [MS-XLS] |
|---|---|
| Struttura del file | [§2.1.4 Record](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/170e90ce-87d7-4758-9331-dcf14cd72388) (header di 4 byte, dati ≤ 8224 byte, poi record `Continue`), §2.1.7.20 Workbook Stream, [§2.1.7.20.3 Globals Substream](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/ca4c1748-8729-4a93-abb9-4602b3a01fb1), [§2.1.7.20.5 Worksheet Substream](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/f41c06f2-9057-49a1-8c3f-a4a4d211fc56), [§2.1.7.20.6 Common Productions](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/a1b3d8b4-7442-41fd-9c57-bbd2a6394082), §2.2.1 Cell Table, §2.3 Record Enumeration |
| Inizio e fine dei substream, Sheet | [§2.4.21 BOF](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/4d6a3d1e-d7c5-405f-bbae-d01e9cb79366), §2.4.103 EOF, [§2.4.28 BoundSheet8](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/b9ec509a-235d-424e-871d-f8e721106501), §2.4.52 CodePage, §2.4.77 Date1904 |
| Valori | [§2.4.221 Row](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/4aab09eb-49ed-4d01-a3b1-1d726247d3c2), §2.4.180 Number, §2.4.220 RK, §2.4.175 MulRk, §2.5.217 RkNumber, §2.4.24 BoolErr, §2.4.20 Blank, §2.4.174 MulBlank, [§2.4.149 LabelSst](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/3f52609d-816f-44a7-aad1-e0fe2abccebd), §2.4.90 Dimensions |
| Stringhe | [§2.4.265 SST](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/b6231b92-d32e-4626-badd-c3310a672bab), [§2.4.107 ExtSST](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/5d981e62-9e25-490a-9a75-b177373e2d79), §2.4.58 Continue, §2.5.293 XLUnicodeRichExtendedString |
| Style di base | §2.4.122 Font, §2.4.126 Format, §2.4.353 XF, §2.4.269 Style, §2.4.188 Palette (facoltativo: §2.4.355 XFExt) |
| Celle unite | §2.4.168 MergeCells |
| Larghezza delle colonne | §2.4.89 DefColWidth, §2.4.53 ColInfo |
| Formule (testo e valore) | [§2.4.127 Formula](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/8e3c6978-6c9f-4915-a826-07613204b244), §2.5.133 FormulaValue, §2.4.268 String (risultato stringa), §2.4.260 ShrFmla, §2.4.4 Array, §2.2.2 Formulas (token), [§2.5.198.3 CellParsedFormula](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/7dd67f0a-671d-4905-b87b-4cc07295e442) e le strutture Ptg in §2.5.198.x |
| Indici (solo in scrittura) | [§2.4.144 Index](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/67c20922-0427-4c2d-96cc-2267d3f09e8c), §2.4.78 DBCell |
| Contenitore | [MS-CFB] §2.1–§2.9 (settori, header, FAT, MiniFAT, DIFAT, directory con albero red-black, limiti), §3 (esempi) |

Fatti verificati che pesano sul design:

- **In xls le formule non sono testo.** `Formula.formula` è una `CellParsedFormula`, cioè una sequenza binaria di token Ptg in notazione postfissa. Per la "formula come testo" serve un **decompilatore** Rgce → testo in lettura e un **compilatore** testo → Rgce in scrittura, con la tabella delle funzioni predefinite. I riferimenti ad altri Sheet passano per `ExternSheet`/`SupBook` nel Globals Substream. Il valore calcolato sta in `FormulaValue`; se è una stringa arriva in un record `String` separato, subito dopo (ABNF `FORMULA = [Uncalced] Formula [Array / Table / ShrFmla / SUB] [String *Continue]`).
- **In BIFF8 una Cell stringa può essere solo `LabelSst`.** La produzione `CELL = FORMULA / Blank / MulBlank / RK / MulRk / BoolErr / Number / LabelSst` non contiene il record `Label`. Un writer conforme deve quindi passare dalla SST.
- **Limiti:** righe ≤ 65.536 (`Rw` a 2 byte) e colonne ≤ 256 (`colMac ≤ 256`, record Row). Il Globals Substream ammette `1*510 Font`, `8*218 Format` e `16*4050 XFExt`, quindi il numero di Style e Number Format distinti è limitato. La Streaming Write xls deve deduplicare gli Style e gestire il superamento delle 65.536 righe (errore o nuovo Sheet).
- **Lunghezza dei record:** ≤ 8224 byte di dati, il resto va in `Continue`. Le stringhe della SST si spezzano tra un record e l'altro. L'ExtSST va calcolata con la formula di §2.4.107 (`dsst = max(cstUnique/128 + 1, 8)`).

### Strutture che impongono stato durante lo streaming (xls)

1. **Contenitore CFB (accesso casuale obbligatorio).** Lo stream `Workbook` è una catena di settori descritta dalla FAT. Header, FAT, DIFAT e directory possono stare ovunque nel file, quindi la **Streaming Read di un xls da input non ricercabile è impossibile** senza salvare l'input. In scrittura, l'header a offset 0 ([MS-CFB] §2.2, [pagina](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/05060311-bfce-4b12-874d-71fd4ce63aea): *"MUST be at the beginning of the file"*) contiene la posizione della directory, il numero di settori FAT e *"the first 109 FAT sector locations"*, che sono noti solo alla fine. Gli stream sotto i 4096 byte vanno nel mini stream, ma lo stream `Workbook` di solito li supera. Serve un output con seek oppure un file temporaneo.
2. **SST nel Globals Substream, prima di tutti i fogli** (ABNF: `… 1*BUNDLESHEET … [SHAREDSTRINGS] ExtSST … EOF`, e il Globals Substream *"MUST be the first substream"*).
   - *Lettura:* la SST va tenuta tutta in memoria (dimensione arbitraria, ma tipicamente molto più piccola dei fogli), oppure indicizzata con ExtSST, che dà gli offset nello stream dei blocchi di stringhe, e riletta con seek.
   - *Scrittura:* poiché `Label` non è ammesso, ogni stringa va nella SST, che però va scritta *prima* dei fogli. Una Streaming Write xls a memoria costante deve **scrivere i fogli su un file temporaneo** e tenere la SST (dizionario dei valori unici) in memoria o su disco. Alla chiusura scrive il Globals Substream e poi copia i fogli.
3. **`BoundSheet8.lbPlyPos`**: *"specifies the stream position of the start of the BOF record for the sheet"*. Si trova nel Globals Substream, prima dei fogli, ma i suoi offset dipendono dalla dimensione del Globals stesso (che contiene la SST) e dei fogli precedenti. In scrittura si fa back-patch dopo aver composto tutto. In lettura gli offset sono noti subito, ma i fogli sono già in ordine nello stream.
4. **`Index` all'inizio di ogni Worksheet Substream** (obbligatorio nell'ABNF: `[Uncalced] Index GLOBALS …`). Contiene la posizione di `DefColWidth` (`ibXF`) e un array `rgibRw` con l'offset di ogni record `DBCell`, cioè uno per blocco di righe. Il numero di blocchi si conosce solo alla fine, quindi l'Index va riservato e patchato, oppure il foglio va composto su file temporaneo. Nel CELLTABLE (`1*(1*Row *CELL 1*DBCell)`) ogni blocco di righe termina con un `DBCell` che punta alla prima `Row` del blocco: bisogna bufferizzare un blocco di righe alla volta. Il blocco ha dimensione limitata, quindi questo non rompe la memoria costante.
5. **`COLUMNS` (DefColWidth, ColInfo) prima del CELLTABLE e `MergeCells` dopo** (ordine dell'ABNF del Worksheet Substream). È la stessa situazione dell'xlsx: larghezze note prima delle righe, merge accumulate e scritte alla fine. In lettura le celle unite si conoscono solo a foglio finito.
6. **Formule condivise (`ShrFmla`).** Le Formula con `fShrFmla = 1` iniziano con `PtgExp`, che punta alla cella master; il `ShrFmla` segue la prima Formula del gruppo. Il lettore deve tenere i ShrFmla del foglio corrente.
7. **Globals Substream in lettura:** Font, Format, XF, Style, CodePage, Date1904, BoundSheet8, SupBook/ExternSheet/Lbl vanno tenuti in memoria. Sono di dimensione limitata.

---

## 3. ods: OASIS OpenDocument

### Versione e dove si trova

- **ODF v1.4, OASIS Standard del 06/10/2025**: [pagina OASIS](https://www.oasis-open.org/standard/open-document-format-for-office-applications-opendocument-version-1-4/). Parti: [1 Introduction](https://docs.oasis-open.org/office/OpenDocument/v1.4/os/part1-introduction/OpenDocument-v1.4-os-part1-introduction.html), [2 Packages](https://docs.oasis-open.org/office/OpenDocument/v1.4/os/part2-packages/OpenDocument-v1.4-os-part2-packages.html), [3 Schema](https://docs.oasis-open.org/office/OpenDocument/v1.4/os/part3-schema/OpenDocument-v1.4-os-part3-schema.html), [4 Formula (OpenFormula)](https://docs.oasis-open.org/office/OpenDocument/v1.4/os/part4-formula/OpenDocument-v1.4-os-part4-formula.html).
- **Versioni ISO:** ISO/IEC 26300 corrisponde a ODF 1.2 (edizione 2015). L'adozione di ODF 1.3 come ISO/IEC 26300 risulta ancora in corso: il catalogo ISO la mostra come DIS (fonte secondaria, non verificata direttamente). Per il Core conviene scrivere ODF 1.4 (o 1.3) e leggere 1.2–1.4, perché i file reali in circolazione sono soprattutto 1.2 e 1.3.

### Termini legali

- **Brevetti.** La Parte 1 v1.4 (sezione Status) dichiara: *"This specification is provided under the RF on Limited Terms Mode of the OASIS IPR Policy"*, cioè licenze royalty-free a condizioni prefissate, da concedere su richiesta. In più, l'[OSP di Microsoft](https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/1c24c7c8-28b0-4ce1-a47d-95fe1ff504bc) copre esplicitamente ODF 1.0, 1.1 (anche nelle versioni ISO/IEC 26300), 1.2 e 1.3 OASIS, con lo stesso impegno sulle versioni future.
- **Copyright del testo.** L'avviso OASIS (Parte 1, Notices) dice: *"may be copied and furnished to others, and derivative works that comment on or otherwise explain it or assist in its implementation may be prepared"*. Il documento in sé non si può modificare.

### Capitoli necessari per la v1

| Funzione v1 | Sezioni ODF 1.4 |
|---|---|
| Package | Parte 2 §2.2 (conformità: ZIP con STORED o DEFLATED), §3.2 e §4 (`META-INF/manifest.xml`, una `file-entry` per file), §3.3 (`mimetype`) |
| Struttura del documento | Parte 3 §3.1.3.2 `office:document-content` (figli: `office:font-face-decls`, `office:automatic-styles`, `office:body`), §3.3 `office:body`, §3.7 `office:spreadsheet`, §3.15.3 `office:automatic-styles`; `styles.xml` in §3.1.3.3 |
| Tabelle, righe, celle | Parte 3 §9.1.2 `table:table`, §9.1.3 `table:table-row`, §9.1.4 `table:table-cell`, §9.1.5 `table:covered-table-cell`, §9.1.6 `table:table-column`; attributi §19.679 `table:number-columns-repeated`, §19.681 `table:number-rows-repeated` |
| Valori | §19.389 `office:value-type` (con la "Table 14 - Value attributes"), §19.388 `office:value`, §19.374 `office:date-value`, §19.386 `office:time-value`, §19.371 `office:boolean-value`, §19.383 `office:string-value` |
| Celle unite | §19.680 `table:number-columns-spanned`, §19.682 `table:number-rows-spanned` (più `table:covered-table-cell`) |
| Larghezza delle colonne | §17.16 `style:table-column-properties`, §20.254 `style:column-width` (lunghezza assoluta) |
| Style di base e Number Format | §16 (stili), in particolare §16.29.2 `number:number-style`, §16.29.11 `number:date-style`; §19.730 `table:style-name`, §19.619 `table:default-cell-style-name` |
| Formule | §19.646 `table:formula`; Parte 4 (OpenFormula) per la sintassi |

Fatti verificati che pesano sul design:

- **In ODF la formula è testo con un prefisso di namespace.** §19.646: *"The attribute value should begin with a namespace prefix followed by ":" … If a namespace prefix is not specified, the namespace defaults to … of:1.2"*. La sintassi è OpenFormula (riferimenti come `[.A1:.B2]`, separatore di argomenti `;`), diversa da quella di Excel. Il valore calcolato sta negli stessi attributi `office:value*` della cella (§19.389).
- **`mimetype` (Parte 2 §3.3):** *"shall be the first file of the zip file. It shall not be compressed, and it shall not use an 'extra field' in its header."* Il writer ZIP deve permettere di scegliere ordine, metodo e campi extra per singola voce.
- **Le celle unite sono inline:** lo span sta sulla cella stessa (`number-columns-spanned`/`number-rows-spanned`), quindi non c'è un elenco finale come in xlsx e xls.
- **Le ripetizioni (`number-rows-repeated`, `number-columns-repeated`)** comprimono righe e celle uguali. In lettura vanno espanse con cautela, senza materializzarle: la specifica non pone limiti al contatore, e un writer può usare una sola riga ripetuta per coprire tutte le righe vuote fino al limite del foglio (osservazione di interoperabilità da verificare sul corpus, non un requisito della specifica).
- **Le larghezze delle colonne sono assolute** (cm, in, pt), mentre xlsx e xls usano unità basate sui caratteri. La conversione richiede le metriche del font (vedi §1).

### Strutture che impongono stato durante lo streaming (ods)

1. **ZIP:** come per xlsx serve la central directory in fondo. In lettura `content.xml` contiene tutti i fogli in un'unica parte, che si legge in streaming dall'inizio alla fine.
2. **`office:automatic-styles` prima di `office:body` in `content.xml`.** Gli stili automatici usati dalle celle (inclusi i Number Format e le larghezze di colonna, che sono stili di colonna) devono comparire *prima* di tutte le tabelle, nello stesso file. Una Streaming Write che scopre gli Style man mano deve fare una di due cose: richiedere che gli Style siano dichiarati prima di scrivere le righe, oppure scrivere il body su un file temporaneo e assemblare `content.xml` alla chiusura. In lettura gli stili automatici vanno tenuti in memoria (dimensione limitata dagli Style distinti).
3. **`table:table-column` prima delle righe** (figli di `table:table`): le larghezze vanno dichiarate prima della prima riga, come in xlsx e xls.
4. **Manifest:** `META-INF/manifest.xml` elenca ogni file del package. Si può scrivere per ultimo, perché l'ordine nel ZIP è libero tranne per `mimetype`.

---

## 4. csv: RFC 4180

- **RFC 4180** "Common Format and MIME Type for Comma-Separated Values (CSV) Files", Y. Shafranovich, ottobre 2005, categoria **Informational** (non è uno standard IETF): [rfc-editor.org/info/rfc4180](https://www.rfc-editor.org/info/rfc4180). È aggiornata da **RFC 7111** (identificatori di frammento per `text/csv`). La revisione `draft-shafranovich-rfc4180-bis-07` (agosto 2024) è un [Internet-Draft scaduto](https://datatracker.ietf.org/doc/draft-shafranovich-rfc4180-bis/), senza valore formale.
- **Termini legali:** testo soggetto a BCP 78/79 (IETF); nessun brevetto noto. Non serve altro.
- **Perimetro v1:** l'intera RFC (§2 definizione del formato, §3 registrazione MIME con i parametri `charset` e `header`). La RFC non definisce encoding (il default di `charset` è US-ASCII), BOM, separatori diversi dalla virgola né tipi di dato. Le scelte di interoperabilità con Excel (UTF-8 con BOM, `;` per i locali europei) sono decisioni di progetto, non requisiti della specifica.
- **Stato in streaming:** nessuno, a parte il buffer di un campo tra virgolette che può contenere a capo. Il csv non ha Style, celle unite, larghezze di colonna né formule: queste funzioni della v1 non hanno equivalente.

---

## 5. Riepilogo dello stato in memoria per File Format e modalità

| | Streaming Read | Streaming Write |
|---|---|---|
| **csv** | Nessuno | Nessuno |
| **xlsx** | Input con seek (central directory ZIP) oppure input salvato su disco; SST intera (o indice su disco); `cellXfs` + `numFmts`; formule master condivise | Insieme degli Style distinti; elenco delle merge fino a fine foglio; larghezze delle colonne note prima della prima riga; la SST si evita con `inlineStr` |
| **xls** | Input con seek (CFB); SST intera o indicizzata via ExtSST; record globali (Font, XF, Format, BoundSheet8, ExternSheet); ShrFmla del foglio | **File temporaneo obbligatorio in pratica**: SST e `lbPlyPos` precedono i fogli, `Index` precede le righe, header CFB a offset 0; dizionario della SST; un blocco di righe (fino a DBCell); merge fino a fine foglio; limiti di 65.536 righe, 256 colonne e 218 Format |
| **ods** | Input con seek (ZIP); stili automatici e `styles.xml` | Stili automatici noti prima del body, oppure body su file temporaneo; larghezze delle colonne prima delle righe |

## 6. Fatti che possono cambiare altre decisioni

1. **La Streaming Write xls a memoria costante richiede un file temporaneo o un output con seek.** Lo impongono tre strutture insieme: SST e `BoundSheet8.lbPlyPos` nel Globals Substream prima dei fogli, `Index` all'inizio di ogni foglio, header CFB a offset 0. In più BIFF8 non ammette `Label` come Cell stringa, quindi la SST non si può evitare. Per la SST, la memoria cresce con il numero di stringhe *distinte*, salvo spostarla su disco.
2. **La "formula come testo" non è un concetto uniforme tra i File Format.** In xlsx è testo in sintassi Excel senza `=`. In ods è testo OpenFormula con il prefisso `of:` e riferimenti `[.A1]`. In xls è una sequenza binaria di token che richiede un compilatore e un decompilatore. Inoltre xlsx e xls usano formule condivise, che obbligano a spostare i riferimenti relativi. Il Core deve decidere se esporre la formula nella sintassi nativa di ciascun formato o tradurla; la traduzione richiede un parser delle formule.
3. **La Streaming Read di xlsx, ods e xls da input non ricercabile** (per esempio uno stream PHP da HTTP) non è garantita dalle specifiche. OPC 2021 ha *eliminato* i requisiti di streaming consumption e CFB è intrinsecamente ad accesso casuale. L'API del Binding dovrebbe richiedere un file o un input con seek, oppure salvare l'input su disco in modo trasparente.
4. **Le larghezze delle colonne non si convertono senza metriche dei font**: xlsx e xls usano unità "carattere della cifra più larga", ods usa lunghezze assolute.
5. **[MS-CFB] ha avuto una revisione Major il 26/10/2026 (13.0)**: conviene leggerne il change tracking (§6) prima di implementare il contenitore.
6. **Brevetti: nessun ostacolo.** L'OSP copre esplicitamente [MS-XLS], [MS-CFB], Office Open XML ed ODF fino alla 1.3. Copre le implementazioni parziali e l'open source (GPL inclusa) e non richiede di firmare nulla.
