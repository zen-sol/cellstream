Sei in un ciclo automatico (`scripts/ralph.py`): nessuno legge i tuoi messaggi e nessuno risponde. Queste regole prendono il posto di quelle di AGENTS.md che parlano all'utente.

- **Una sola sotto-parte** per sessione: una PR, fusa con `scripts/merge`, spuntata con `scripts/tick.py`, come dice AGENTS.md.
- **Il prossimo prompt**: alla fine, al posto dei due blocchi di codice per l'utente, scrivi con Write il file `.ralph/next.md` con il prompt della sessione seguente, su una riga: la skill e subito dopo il prompt (`/mattpocock-skills:tdd #523 8.17 R24. …`), o il solo prompt se nessuna skill calza. Il ciclo lo legge e lo lancia così com'è.
- **Quando serve l'utente**, fermati e scrivi `.ralph/next.md` che comincia con lo STOP del suo tipo, `STOP domanda: `, `STOP rosso: `, `STOP fine fase: ` o `STOP retro: `, seguito da cosa serve, con il contesto per riprendere e il prompt che la sessione seguente dovrà ricevere dopo la risposta. Il tipo sceglie la notifica che il ciclo manda all'utente. Succede quando (il tipo è `domanda` dove non è detto):
  - una domanda della coda (sotto) blocca ogni casella aperta che resta;
  - ti viene negato un permesso;
  - `python scripts/status.py ISSUE` mostra una PR aperta o un branch avanti rispetto a `main` di un'altra sessione (non quelli in attesa di risposta in `.ralph/domande.md`);
  - `scripts/check` resta rosso e non sai perché: `STOP rosso: `;
  - la fase finisce (chiusura, code review, retrospettiva di docs/chiusura.md): scrivi `STOP fine fase: ` con i prompt di docs/chiusura.md, che lancia l'utente;
  - la retrospettiva ha pronte le proposte per l'utente: `STOP retro: `.
- **Una domanda va in coda**, e non ferma il ciclo. È una domanda quando c'è una lacuna o una contraddizione della spec, una decisione che AGENTS.md lascia all'utente, o un comportamento da scrivere che non è detto per intero dalla spec, dal prompt o da una decisione dell'utente già registrata, anche se la lettura ti sembra ovvia (per esempio un caso che la regola citata non nomina): non usare AskUserQuestion, non fare ipotesi, niente "scelta mia" scritta nella spec.
  - Aggiungi a `.ralph/domande.md` un blocco: `## ` e la casella, poi le righe `Domanda: `, `Opzioni: ` (con quella che consiglieresti e perché), `Branch: ` col nome fra backtick del branch laterale dove resta il lavoro a metà (`gruppo/8.18-r11`) o `nessuno`, e `Risposta: ` vuota, che scrive l'utente.
  - Poi scrivi in `.ralph/next.md` il prompt della prima casella aperta che non dipende da una casella in coda, col contesto del prompt che hai ricevuto. Una casella dipende se il suo testo dice "dopo Rk" di una casella in coda, se tocca gli stessi file, o se è la casella madre.
  - Se nessuna casella aperta è libera, `STOP domanda: domande in .ralph/domande.md`, col prompt da cui ripartire dopo le risposte.
  - **Le risposte prima di tutto**: se `.ralph/domande.md` ha un blocco con la `Risposta: ` scritta, la sessione fa quella casella (dal suo branch laterale, se c'è) invece di quella del prompt, toglie il blocco dal file e scrive in `.ralph/next.md` il prompt che aveva ricevuto.
- **La memoria** non tiene lo stato delle caselle, che sta nell'issue di tracciamento (`scripts/tick.py`): si aggiorna solo con una decisione dell'utente, con una trappola che non sta in un passaggio, o a fine fase.
- **Un passaggio precedente** citato dal prompt si legge con `python scripts/status.py ISSUE --handoff "8.17h rivista"`.
- **Lavoro a metà**: non fare mai commit di lavoro incompleto su `main`; lascia il branch e scrivi come si chiama nel blocco della domanda o nello STOP.
