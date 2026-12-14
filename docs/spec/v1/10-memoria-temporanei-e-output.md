## 10. Memoria, temporanei e output

### 10.1 Memory Budget

([Contabilità e budget della memoria del Core in PHP](https://github.com/zen-sol/cellstream/issues/14))

- **Per istanza**: ogni Reader e Writer ha il suo. Default **64 MB**, slegato da `memory_limit`. Valori sotto 1 MiB rifiutati. Nessun valore "illimitato".
- **Contabilità esplicita** (stima conservativa: capacità allocata più overhead stimato per voce) su: deposito delle stringhe in lettura, cache di deduplicazione della SST in scrittura, tabelle degli Style, buffer di riga, master delle formule condivise, celle unite, blocco di 32 righe di xls, singolo evento XML, singolo campo csv.
- **Al raggiungimento**: il deposito delle stringhe si riversa su disco, la cache di deduplicazione si congela; tutto il resto dà `MemoryBudgetExceeded` (avvelenante).
- **Non si contano** le strutture di dimensione fissa: il compressore deflate (circa 300 KB). Rientra nel margine di §11.
- **Central directory dello ZIP in lettura** ([#588](https://github.com/zen-sol/cellstream/issues/588) D3): ogni entry costa i byte UTF-8 del nome decodificato (cp437, o UTF-8 con caratteri di sostituzione: fino al triplo dei byte grezzi; [#523](https://github.com/zen-sol/cellstream/issues/523) 8.17 R14) più 64, oltre il budget `MemoryBudgetExceeded`; la rilevazione del formato la rilascia prima che il Reader la rilegga (§9.1). Prima la crate `zip` allocava dal conteggio dichiarato dalla fine della central directory, fuori budget.
- **Container CFB in lettura**: il DIFAT (4 byte ogni 64 KiB di file in versione 3), i settori della catena della directory (4 byte per settore, contati prima di allocarli, #523 8.17 R15) e lo stack della ricerca di uno stream si contano; il settore della FAT in uso e l'header sono strutture di dimensione fissa (§9.2). Il lettore è nostro dalla [#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R5 ([#303](https://github.com/zen-sol/cellstream/issues/303)): prima la crate `cfb` teneva in RAM la FAT intera, circa il 2,6% del file, fuori budget.
- **Data style di ods in lettura** (§9.3, §5.3.1): i figli, i `style:map` e il loro testo si contano mentre si leggono, ogni voce al doppio della sua dimensione e ogni testo al doppio dei suoi byte, e si rilasciano quando il data style è tradotto e contato com'è nelle tabelle degli Style ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.17 R29). Prima si contava solo il data style tradotto: milioni di `<number:text>` passavano il budget.
- **Buffer di riga di xls in lettura** ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.17 R40): le Cell di un record in attesa di entrare nella riga si contano, la capacità della coda più il testo e i token Ptg di ogni Cell, e si restituiscono al record seguente, con la capacità oltre quel record (un `MulRk` o un `MulBlank` fino a 32.764 Cell in un record di 65.535 byte, oltre gli 8.224 di [MS-XLS] 2.1.4). I caratteri UTF-16 di una stringa di BIFF8 si contano, due byte ciascuno, mentre si decodificano; il `SummaryInformation` si legge in un buffer della dimensione contata. Prima la coda teneva la capacità del record più grande dello Sheet, fuori budget.
- **Buffer di riga dei Writer xlsx, xls e ods** ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.17 R60): oltre alla capacità della lista delle Cell preparate, ogni Cell conta i byte che tiene sullo heap mentre si prepara (il testo della Formula o il suo `rgce`, gli Sheet che cita, il testo del valore), e li restituisce a fine riga; una riga oltre il budget si ferma così alla Cell che lo supera, prima di essere serializzata.
- **quick-xml** non ha un tetto: il Core limita la dimensione di ogni evento e di ogni testo accumulato tramite il budget. Il buffer degli eventi resta contato finché si legge la parte, e si conta appena l'evento è letto, prima che chi lo riceve prenoti altra memoria: il doppio dei byte letti, che all'evento successivo diventa la capacità esatta del buffer ([#523 8.17 R13](https://github.com/zen-sol/cellstream/issues/523)); un evento può occupare al massimo metà dello spazio libero (il buffer può crescere fino al doppio di ciò che contiene), oltre dà `MemoryBudgetExceeded`. Anche i nomi degli elementi aperti, che quick-xml tiene per controllare i tag di chiusura, restano contati finché l'elemento si chiude, al doppio dei loro byte; un nome che non ci sta dà `MemoryBudgetExceeded` ([#523 8.16](https://github.com/zen-sol/cellstream/issues/523): fuzz ods, 256 elementi annidati con nomi da 31 KB). Allo stesso modo le dichiarazioni `xmlns` dell'elemento, che quick-xml copia per risolvere i prefissi: il doppio di prefisso, URI e 32 byte per dichiarazione, senza un tetto proprio oltre a quello di quick-xml (128 dichiarazioni aperte); a End l'elemento restituisce ciò che ha contato al suo Start ([#523 8.17 R12](https://github.com/zen-sol/cellstream/issues/523)).
- **Contatore globale** della memoria nativa (solo nel Binding) per `memory_usage()` e `memory_peak_usage()`.
- La memoria del Core non conta per `memory_limit` di PHP nella v1.

### 10.2 Shared Strings Table

([Shared Strings Table e indici globali a memoria bassa](https://github.com/zen-sol/cellstream/issues/9))

- **Lettura** (xlsx e xls): un solo deposito delle stringhe. Buffer compatto in RAM (byte contigui più vettore di offset) finché il budget lo permette, e **mai oltre la metà del budget né oltre 4 MiB** suoi, come la cache di deduplicazione in scrittura, così gli Style, le master delle Formule condivise e il buffer di riga trovano sempre spazio. Oltre, le stringhe già in RAM restano lì, le successive vanno in due file temporanei anonimi, uno con i byte delle stringhe e uno con i loro offset di fine (indice a larghezza fissa, `u64`), e una lettura costa un seek per file ([Grilling della Fase 4](https://github.com/zen-sol/cellstream/issues/171), Q11). "Metà del budget" si misura sul budget in uso in totale, non sul solo deposito: se gli Style ne prendono molto, il deposito si riversa prima ([Fase 4, 4.4](https://github.com/zen-sol/cellstream/issues/178)). I 4 MiB invece si misurano sul solo deposito, così leggere L costa quanto leggere S (§11 (a); decisione dell'utente, [#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R4). Una stringa riletta dal disco va in un buffer unico, riusato dalla lettura successiva e contato nel Memory Budget; più di 4.294.967.296 stringhe (2^32, gli indici da 0 a `u32::MAX`) danno `Corrupt` (nessun indice del file le può nominare); un file temporaneo incoerente dà `Io`, perché è nostro e non dell'input (decisioni dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)). Caricato in modo lazy alla prima Cell che lo usa, resta fino alla chiusura del Reader.
- **Scrittura** (xlsx e xls): voci accodate a un file temporaneo e copiate nel file finale a `finish()`. **Deduplicazione limitata**: cache con chiave la stringa intera (confronto esatto, mai il solo hash), contata nel budget e mai oltre la metà del budget né oltre 4 MiB suoi, così le strutture che non si congelano trovano sempre spazio e scrivere L costa quanto scrivere S (§11 (a), [#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R4); quando è piena si **congela** (le stringhe già in cache restano deduplicate, le nuove si accodano come duplicati).
- Gli Style restano sempre in RAM, in lettura e in scrittura.

### 10.3 File temporanei

([File temporanei del Core: compressione, posizione e pulizia](https://github.com/zen-sol/cellstream/issues/26))

- **Solo file anonimi** con `tempfile::tempfile_in(temp_dir)`: il sistema operativo li cancella anche dopo un bailout, un `kill -9` o un crash. Il `Drop` chiude solo gli handle.
- Cartella: opzione `temp_dir`; default `std::env::temp_dir()` nel Core, INI `cellstream.temp_dir` poi `sys_get_temp_dir()` nel Binding. Il Core non crea la cartella: se manca o non è scrivibile dà `Io`.
- Un Writer xlsx, xls o ods crea i temporanei già in `create`. Il riversamento della SST in lettura resta lazy (un `Io` lì avvelena il Reader).
- **Nessuna compressione** nella v1, tranne il corpo di `content.xml` di ods, che va nel temporaneo già nella forma deflate della entry (§9.3).

| Operazione | Su disco | Caso peggiore |
|---|---|---|
| Scrittura xlsx | Shared Strings Table | ≈ byte delle stringhe |
| Scrittura xls | Sheet e SST fino all'assemblaggio | ≈ BIFF non compresso (circa 250 MB per Sheet pieno) |
| Scrittura ods | corpo di `content.xml`, compresso | ≈ dimensione del file |
| Lettura da sorgente senza seek | copia dell'input (`spool`) | = dimensione del file |
| Lettura xlsx/xls | riversamento della SST | ≈ byte delle stringhe distinte + 8 byte per stringa |
| csv | niente | 0 |

La documentazione utente dichiara questo requisito per ogni File Format.

### 10.4 Output su percorso

Con un percorso (`create_path`, `Writer::create($path)`) si scrive su un file fratello nascosto nella stessa cartella (`.<nome>.cellstream-<random>.tmp`), rinominato sopra la destinazione a `finish()`. Sul percorso non c'è mai un file parziale e un file esistente resta intatto se qualcosa fallisce. Il fratello si cancella nel `Drop`; resta orfano solo con `kill -9` o mancanza di corrente. Prima della rinomina il fratello si scrive su disco (`sync_all`). Ha i permessi di un file nuovo (`File::create`: su Unix 0666 meno l'umask), non quelli di un file esistente sulla destinazione. Il punto iniziale lo nasconde solo su Unix: su Windows resta visibile. Con un `W: Write` generico i byte già inviati restano (documentato).
