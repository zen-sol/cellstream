# cellstream

Libreria per leggere e scrivere fogli di calcolo (csv, xls, xlsx, ods) con memoria bassa e costante: un core Rust e un'estensione PHP.

## Documento

**Workbook**:
Un intero documento di foglio di calcolo, comunque sia codificato su disco: contiene uno o più Sheet.
_Avoid_: file, documento, cartella di lavoro

**Sheet**:
Una griglia di Cell con nome all'interno di un Workbook. Un file csv è un Workbook con un solo Sheet.
_Avoid_: worksheet, foglio, tab

**Cell**:
L'intersezione di una riga e di una colonna in uno Sheet: contiene un valore e, facoltativamente, uno Style.
_Avoid_: campo

**Style**:
L'aspetto di una Cell (font, colori, bordi, allineamento, Number Format). Si distingue dal valore della Cell.
_Avoid_: formattazione, format

**Number Format**:
La regola che stabilisce come si visualizza il valore numerico di una Cell (per esempio `0.00%`, `dd/mm/yyyy`). Fa parte dello Style.
_Avoid_: format, mask

## Codifica

**File Format**:
La codifica su disco di un Workbook: csv, xls (BIFF8), xlsx (OOXML) oppure ods (OpenDocument).
_Avoid_: format, type, extension

## Modalità di accesso

**Streaming Read**:
Lettura di un Workbook una riga alla volta in un solo passaggio in avanti, con memoria che non cresce con la dimensione del file.
_Avoid_: parse, load

**Streaming Write**:
Produzione di un Workbook aggiungendo le righe in ordine, con memoria che non cresce con la dimensione del file.
_Avoid_: export, dump

**Editing**:
Apertura di un Workbook esistente, modifica di Cell arbitrarie e salvataggio. Si distingue sia dalla Streaming Read sia dalla Streaming Write.
_Avoid_: update, modify

## Prodotto

**Core**:
La libreria Rust che implementa ogni File Format e ogni modalità di accesso, senza dipendere da alcun linguaggio ospite.
_Avoid_: engine, backend

**Binding**:
Lo strato che espone il Core a un linguaggio ospite. Il primo è l'estensione PHP.
_Avoid_: wrapper, port
