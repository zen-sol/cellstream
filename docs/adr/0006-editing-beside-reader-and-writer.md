# Editing accanto a Reader e Writer, non sopra di loro

L'Editing è un tipo nuovo, l'`Editor`, con un percorso suo sopra il livello grezzo: raccoglie le modifiche in qualsiasi ordine, poi in `save` scorre il file una volta, copia ciò che non si tocca e riscrive solo ciò che cambia. Non passa dal modello di Reader e Writer.

Il motivo è la fedeltà. Il Reader scarta ciò che il modello non rappresenta e il Writer scrive da zero ogni tabella, per esempio `styles.xml`: una copia che passa da lì perde grafici, commenti, convalide e Style fuori perimetro. Il livello grezzo di [ADR 0003](0003-raw-layer-under-the-model.md) riconosce anche le unità sconosciute, ma da solo non basta: non dà i loro byte originali, che l'Editing aggiunge (parti dello ZIP già compresse, testo originale di un elemento XML, record e stream di xls).

Conseguenze:

- Reader e Writer non cambiano, e l'API esistente nemmeno.
- Le modifiche alle Cell stanno in RAM, dentro un solo Memory Budget; le righe aggiunte in fondo vanno in un file temporaneo. La memoria non cresce con la dimensione del file.
- La Shared Strings Table originale non si precarica: si copia in streaming, con le stringhe nuove in fondo, così gli indici restano validi.
- Senza un motore di calcolo i Cached Result diventano vecchi dopo una modifica: le regole sono in §9.6 della spec.

## Considered Options

- *Un Reader e un Writer collegati* (come `convert_path`): poco codice nuovo, ma perde tutto ciò che il modello non capisce.
- *Modifiche solo in ordine di Sheet, riga e colonna*: memoria costante anche con milioni di modifiche, ma scomodo per compilare un modello, dove le Cell si riempiono in ordine sparso.
- *Prima il motore di calcolo* ([#31](https://github.com/zen-sol/cellstream/issues/31)): risolverebbe solo i Cached Result vecchi, e ha bisogno dell'Editing per rimettere i risultati in un file esistente. Viene dopo.
