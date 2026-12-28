# cellstream

Libreria per leggere e scrivere fogli di calcolo (csv, xls, xlsx, ods) con memoria bassa e costante: un core Rust e un'estensione PHP.

## Documento

**Workbook**:
Un intero documento di foglio di calcolo, comunque sia codificato su disco: contiene uno o più Sheet.
_Avoid_: file, documento, cartella di lavoro

**Sheet**:
Una griglia di Cell con nome all'interno di un Workbook. Un file csv è un Workbook con un solo Sheet. Un foglio grafico, di dialogo, di macro o un modulo VB è uno Sheet di un altro Sheet Kind, senza Cell da leggere.
_Avoid_: worksheet, foglio, tab

**Sheet Kind**:
Il tipo di uno Sheet: foglio di lavoro (`Worksheet`), foglio grafico (`Chartsheet`), foglio di dialogo (`DialogSheet`), foglio di macro di Excel 4 (`MacroSheet`) o modulo VB (`VbModule`). Si legge da xls e xlsx; in ods e csv ogni Sheet è un foglio di lavoro. Solo un foglio di lavoro ha righe.
_Avoid_: sheet type, tipo di foglio

**Sheet Visibility**:
Se uno Sheet si vede: visibile, nascosto (l'utente lo può mostrare di nuovo) o molto nascosto (solo una macro o il file lo possono mostrare). Si legge e si scrive in xls, xlsx e ods; un csv la ignora.
_Avoid_: stato, hidden flag

**Active Sheet**:
Lo Sheet che un programma mostra quando apre il Workbook: quello che era aperto al salvataggio. In scrittura uno solo, visibile; senza una scelta è il primo visibile.
_Avoid_: selected sheet, sheet corrente

**Frozen Panes**:
Le prime righe e le prime colonne di uno Sheet che restano ferme mentre si scorre il resto. Si contano: 2 righe e 1 colonna. I riquadri divisi ma non bloccati non sono Frozen Panes.
_Avoid_: split, blocca riquadri, freeze

**Page Orientation**:
Come si stampano le pagine di uno Sheet: verticali (Portrait) o orizzontali (Landscape). Un file può non dirlo. Non è l'orientamento del testo di una Cell.
_Avoid_: orientamento, orientation da solo

**Cell**:
L'intersezione di una riga e di una colonna in uno Sheet: contiene un valore e, facoltativamente, uno Style.
_Avoid_: campo

**Value**:
Il contenuto di una Cell: esattamente uno fra vuoto, stringa, numero, booleano, Error Value, data, data-ora e Duration. Una Formula non è un Value.
_Avoid_: contenuto, dato

**Formula**:
Il testo di calcolo associato facoltativamente a una Cell (per esempio `=SUM(A1:A3)`), sempre in Canonical Formula Syntax. Il Value di una Cell con Formula è il suo Cached Result.
_Avoid_: espressione, funzione

**Array Formula**:
Una Formula che lavora su matrici e può dare più di un risultato, uno per Cell del suo Array Range. Sta nella Cell in alto a sinistra; le altre Cell hanno solo il loro Value.
_Avoid_: formula matriciale, CSE (da solo), array

**Array Kind**:
Come una Array Formula riempie le Cell: `Dynamic` si espande su quante ne servono (solo in xlsx), `Classic` (inserita con Ctrl+Maiusc+Invio) riempie il suo Array Range e basta. Una Formula senza Array Kind è una Formula normale.
_Avoid_: array type, tipo di formula

**Array Range**:
Le Cell che una Array Formula riempie, a partire dalla sua.
_Avoid_: ref, spill range

**Canonical Formula Syntax**:
L'unica sintassi in cui cellstream legge e scrive le Formule, qualunque sia il File Format: quella di Excel con `=` iniziale, nomi di funzione in inglese, `,` fra gli argomenti, `.` decimale e riferimenti A1. È la Formula come la mostra Excel nella barra della formula, senza i prefissi e le forme di servizio che il File Format aggiunge (`_xlfn.`, `_xlpm.` di un parametro di `LET` e `LAMBDA` nel suo ambito, `_xlfn.SINGLE` e `_xlfn.ANCHORARRAY`, che si mostrano `@` e `#`).
_Avoid_: sintassi nativa, sintassi Excel, formula localizzata

**Cached Result**:
Il risultato di una Formula così come è stato salvato nel file dall'ultimo programma che l'ha calcolata. Può mancare.
_Avoid_: valore calcolato, risultato

**Error Value**:
Un Value che rappresenta un errore di calcolo, come `#DIV/0!` o `#N/A`.
_Avoid_: errore (da solo: si confonde con gli errori di lettura e scrittura)

**Duration**:
Un Value che misura un intervallo di tempo, anche oltre le 24 ore o negativo (per esempio `36:30`). Anche un'ora del giorno senza data è una Duration.
_Avoid_: ora, time

**Date System**:
L'epoca da cui un Workbook conta i giorni delle date seriali: 1900 oppure 1904.
_Avoid_: epoca, base date

**Rich Text**:
Una stringa composta da più tratti con aspetto diverso all'interno della stessa Cell. In lettura il Value della Cell è la stringa intera, e i tratti si chiedono a parte.
_Avoid_: testo formattato

**Text Run**:
Un tratto di un Rich Text: un pezzo della stringa e il suo font. Ciò che il font non dice è del font della Cell.
_Avoid_: span, segmento, run (da solo)

**Style**:
L'aspetto di una Cell (font, colori, bordi, allineamento, Number Format). Si distingue dal valore della Cell.
_Avoid_: formattazione, format

**Normal Font**:
Il font delle Cell il cui Style non ne nomina uno, uno solo per Workbook. La larghezza delle sue cifre è l'unità di misura delle larghezze delle colonne.
_Avoid_: default font, font predefinito, font base

**Number Format**:
La regola che stabilisce come si visualizza il valore numerico di una Cell (per esempio `0.00%`, `dd/mm/yyyy`). Fa parte dello Style.
_Avoid_: format, mask

**Style Fidelity**:
Quanto deve essere fedele lo Style scritto quando il File Format di destinazione non sa rappresentarlo: approssimato al più vicino (Approximate) oppure rifiutato con un errore (Strict).
_Avoid_: strict mode (da solo), lossy

**Document Properties**:
I metadati descrittivi di un Workbook nel suo insieme (titolo, oggetto, autore, parole chiave, descrizione, autore dell'ultima modifica, date di creazione e di modifica, categoria, responsabile, azienda, stato, e le proprietà personalizzate, ognuna con un nome), separati dalle Cell. Non influiscono mai sui Value.
_Avoid_: metadati, proprietà del file, summary information

## Codifica

**File Format**:
La codifica su disco di un Workbook: csv, xls (BIFF8), xlsx (OOXML) oppure ods (OpenDocument).
_Avoid_: format, type, extension

**Shared Strings Table**:
La tabella delle stringhe distinte di un Workbook, a cui le Cell stringa rimandano per indice. Esiste in xlsx e xls.
_Avoid_: SST (da solo), string pool

**Cell Format**:
La combinazione deduplicata di Font, Fill, Border, allineamento e Number Format che un File Format salva una volta e a cui le Cell rimandano per indice: l'XF di xls e xlsx. Si distingue dallo Style che l'utente registra: più Style possono avere lo stesso Cell Format.
_Avoid_: XF (fuori dai moduli di xls e xlsx), format

**Type Inference**:
Il riconoscimento del tipo di Value (numero, booleano, data...) dal testo di un campo di un File Format che non dichiara i tipi, come il csv. Senza Type Inference ogni campo è una stringa o vuoto.
_Avoid_: parsing dei tipi, auto-detect

## Modalità di accesso

**Streaming Read**:
Lettura di un Workbook una riga alla volta, con memoria che non cresce con la dimensione del file. Ogni Sheet si legge in un solo passaggio in avanti, uno Sheet alla volta; gli Sheet si possono visitare in qualsiasi ordine.
_Avoid_: parse, load

**Streaming Write**:
Produzione di un Workbook aggiungendo le righe in ordine, con memoria che non cresce con la dimensione del file.
_Avoid_: export, dump

**Unread Content**:
Ciò che un Workbook contiene e nessuna Streaming Read dà: immagini, grafici, commenti, macro, tabelle pivot, convalide, formattazioni condizionali, tabelle, nomi definiti. Si può contare per tipo; in una Conversion si perde sempre, ma non è una Loss.
_Avoid_: unsupported content, contenuto ignorato

**Editing**:
Apertura di un Workbook esistente, modifica di Cell arbitrarie e salvataggio, sullo stesso file o su uno nuovo. Ciò che non si modifica resta com'è, anche se cellstream non lo capisce. Si distingue sia dalla Streaming Read sia dalla Streaming Write, e da una Conversion, che non conserva gli Unread Content.
_Avoid_: update, modify

**Conversion**:
Copia di un Workbook da un file a un altro, di qualunque File Format, in una sola chiamata: una Streaming Read e una Streaming Write insieme.
_Avoid_: export, transcodifica, save as

**Export**:
Copia dei Value di un Workbook, e delle Formule dove c'è posto, in un formato che non è un File Format, come JSON. Non copia né Style, né larghezze, né celle unite.
_Avoid_: Conversion, dump

**Loss**:
Ciò che cellstream legge dalla sorgente di una Conversion e la destinazione non tiene: una Formula, un Error Value, uno Style, un intervallo di Cell unite, le Document Properties, uno Sheet o la sua visibilità. Un altro Value non è mai una Loss: se la destinazione non lo tiene, la Conversion fallisce. In una Export è un Error Value, che diventa `null`, una Formula, uno Sheet o un carattere che il formato non tiene.
_Avoid_: warning, avviso, degradazione

**Conversion Report**:
L'elenco delle Loss di una Conversion o di un Export: per ogni motivo quante sono e le prime, con lo Sheet, la Cell e la causa. A parte, gli Unread Content della sorgente.
_Avoid_: log, summary

## Prodotto

**Core**:
La libreria Rust che implementa ogni File Format e ogni modalità di accesso, senza dipendere da alcun linguaggio ospite.
_Avoid_: engine, backend

**Binding**:
Lo strato che espone il Core a un linguaggio ospite. Il primo è l'estensione PHP.
_Avoid_: wrapper, port

**Memory Budget**:
La quantità massima di memoria che il Core può usare per un singolo Workbook aperto in lettura o in scrittura. Raggiunto il Memory Budget, il Core riversa su disco ciò che può; altrimenti fallisce.
_Avoid_: memory limit (è quello di PHP), quota
