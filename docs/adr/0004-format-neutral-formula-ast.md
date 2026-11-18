# AST delle Formule neutro rispetto al formato

Nel Core ogni traduzione di Formula passa da un unico albero sintattico interno, neutro rispetto al File Format: testo xlsx, testo OpenFormula di ods o Ptg di xls si analizzano in AST, e dall'AST si emette la forma di destinazione o la Canonical Formula Syntax. Il parser unico già previsto per la scrittura è il parser di questo AST, e lo usa anche la lettura di ods; il decompilatore e il compilatore di xls producono e consumano lo stesso AST.

Il motivo sono due usi futuri. Il motore di calcolo ha bisogno di un albero da valutare. L'Editing, per inserire o cancellare righe e colonne, deve spostare ogni riferimento di ogni Formula. Con traduttori stringa → stringa per ogni coppia di formati, entrambi ripartirebbero da zero.

L'AST resta interno: nessuna API pubblica nella v1.

## Considered Options

- *Traduttori diretti per ogni coppia* (ods ↔ canonica con sostituzioni di testo, Ptg ↔ testo): meno codice nella v1, ma nessuna struttura riusabile per il calcolo o per lo spostamento dei riferimenti.
