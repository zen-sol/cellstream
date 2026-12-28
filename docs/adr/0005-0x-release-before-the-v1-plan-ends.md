# Prima una 0.x pubblica, poi perdite di dati e nuove funzionalità

Il piano originale di §15 finiva con la Fase 8, "misure e rilascio": benchmark, fuzzing e checklist del primo rilascio insieme. Decisione dell'utente alla chiusura della Fase 6 ([#357](https://github.com/zen-sol/cellstream/issues/357)): dopo il Binding PHP (Fase 7), la Fase 8 diventa solo analisi (benchmark da indagare, fuzzing, revisione della codebase), **senza rilascio**. Segue la Fase 9, le issue `futuro` che cambiano l'API pubblica, poi una seconda analisi e il rilascio di una **0.x** pubblica. Solo dopo vengono la Fase 10, le issue `futuro` sulle perdite di dati, e la Fase 11, le nuove funzionalità, come aggiornamenti 0.x. La 1.0 arriva quando l'API è considerata stabile. (2026-12-28: prima della 1.0 viene anche la Fase 12, l'Editing, [#29](https://github.com/zen-sol/cellstream/issues/29).)

L'obiettivo è non introdurre breaking change dopo la 1.0, in un progetto troppo vasto per decidere tutto all'inizio. Due fatti guidano l'ordine:

- **Una breaking change cambia ciò che esiste; un'aggiunta no.** Le perdite di dati e le funzionalità nuove sono per lo più aggiunte, quindi possono arrivare dopo il rilascio. Le issue che cambiano l'API vanno fatte prima, finché nessuno la usa.
- **Una 0.x dà riscontri veri senza promettere stabilità**: per SemVer, Cargo e Composer, il passaggio da 0.1 a 0.2 è breaking (`^0.1` non installa la 0.2), come già prevede §13 ("`0.x` fino alla spec della v1").

La seconda analisi misura l'effetto dei cambi d'API della Fase 9, così il rilascio non si basa su benchmark vecchi. I crash trovati dal fuzzing si correggono prima della 0.x, perché un panic su un file ostile è un problema di sicurezza e non di qualità; le perdite di dati ancora aperte vanno nei limiti noti del README.

Prima della Fase 7, un breve grilling sulle proposte di scrittura agnostica rispetto al formato ([#459](https://github.com/zen-sol/cellstream/issues/459)) e di lettura e scrittura in base64 ([#460](https://github.com/zen-sol/cellstream/issues/460)) decide se toccano la forma dell'API PHP; se la toccano, entrano nella Fase 9.

## Considered Options

- *Il piano originale* (Fase 8 con rilascio subito dopo il Binding): rilascio prima, ma con le issue `futuro` che cambiano l'API ancora aperte, quindi breaking change dopo il rilascio.
- *Rilascio solo dopo tutte le issue `futuro`*: nessun riscontro esterno fino alla fine e un lavoro di perfezionamento senza un punto d'arrivo naturale.
