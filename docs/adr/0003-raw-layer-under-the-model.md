# Livello grezzo sotto il modello per ogni File Format

Nel Core ogni File Format è diviso in due livelli interni. Il livello grezzo legge e scrive le unità native del formato: eventi XML per parte (xlsx, ods) e record BIFF (xls), compresi quelli che il modello non conosce, più il testo nativo delle Formule. Il livello del modello (Value, Style, Formula in Canonical Formula Syntax) si costruisce sopra il primo, in lettura e in scrittura. Per xls fra lo stream CFB e il parser dei record c'è un livello di byte separato.

Il motivo è l'Editing futuro a memoria bassa, che assumiamo sia una riscrittura in streaming: si legge il Workbook, si applicano le modifiche ordinate e si riscrive tutto, copiando tale e quale ciò che il modello non capisce (grafici, convalide, commenti, Style fuori perimetro, Formule non traducibili). Senza un livello grezzo questa copia non è possibile e i lettori andrebbero riscritti. Il livello di byte di xls è il punto in cui inserire la decifratura RC4 di BIFF8, che è per record e dipende dall'offset nello stream. Per xlsx e ods la decifratura avvolge invece la sorgente `Read + Seek`.

Il livello grezzo resta interno: nessuna API pubblica nella v1.

**Nota (2026-12-28)**: l'Editing della Fase 12 mostra che il livello grezzo riconosce le unità sconosciute ma non ne dà i byte originali. Li aggiunge l'Editing, con un percorso suo accanto a Reader e Writer ([ADR 0006](0006-editing-beside-reader-and-writer.md)).

## Considered Options

- *Parser diretto verso il modello*: più semplice e un po' più veloce, ma scarta subito ciò che il modello non rappresenta. L'Editing richiederebbe di rifare ogni lettore e ogni scrittore.
- *Conservare il file originale e modificarlo sul posto*: impossibile a memoria bassa con ZIP compressi e con gli offset assoluti di xls.
