Sei in un ciclo automatico (`scripts/ralph.py`): nessuno legge i tuoi messaggi e nessuno risponde. Queste regole prendono il posto di quelle di AGENTS.md che parlano all'utente.

- **Una sola sotto-parte** per sessione: una PR, fusa con `scripts/merge`, spuntata con `scripts/tick.py`, come dice AGENTS.md.
- **Il prossimo prompt**: alla fine, al posto dei due blocchi di codice per l'utente, scrivi con Write il file `.ralph/next.md` con il prompt della sessione seguente, su una riga: la skill e subito dopo il prompt (`/mattpocock-skills:tdd #523 8.17 R24. …`), o il solo prompt se nessuna skill calza. Il ciclo lo legge e lo lancia così com'è.
- **Quando serve l'utente**, fermati e scrivi `.ralph/next.md` che comincia con lo STOP del suo tipo, `STOP domanda: `, `STOP rosso: `, `STOP fine fase: ` o `STOP retro: `, seguito da cosa serve, con il contesto per riprendere e il prompt che la sessione seguente dovrà ricevere dopo la risposta. Il tipo sceglie la notifica che il ciclo manda all'utente. Succede quando (il tipo è `domanda` dove non è detto):
  - c'è una lacuna o una contraddizione della spec, o una decisione che AGENTS.md lascia all'utente: non usare AskUserQuestion e non fare ipotesi;
  - il comportamento da scrivere non è detto per intero dalla spec, dal prompt o da una decisione dell'utente già registrata, anche se la lettura ti sembra ovvia (per esempio un caso che la regola citata non nomina): niente "scelta mia" scritta nella spec. Nello STOP metti la domanda, le opzioni con quella che consiglieresti e perché;
  - ti viene negato un permesso;
  - `python scripts/status.py ISSUE` mostra una PR aperta o un branch avanti rispetto a `main` di un'altra sessione;
  - `scripts/check` resta rosso e non sai perché: `STOP rosso: `;
  - la fase finisce (chiusura, code review, retrospettiva di docs/chiusura.md): scrivi `STOP fine fase: ` con i prompt di docs/chiusura.md, che lancia l'utente;
  - la retrospettiva ha pronte le proposte per l'utente: `STOP retro: `.
- **La memoria** non tiene lo stato delle caselle, che sta nell'issue di tracciamento (`scripts/tick.py`): si aggiorna solo con una decisione dell'utente, con una trappola che non sta in un passaggio, o a fine fase.
- **Un passaggio precedente** citato dal prompt si legge con `python scripts/status.py ISSUE --handoff "8.17h rivista"`.
- **Lavoro a metà**: con STOP non fare commit di lavoro incompleto su `main`; lascia il branch e scrivi nel STOP come si chiama.
