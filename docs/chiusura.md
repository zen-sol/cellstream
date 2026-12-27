# Passi di chiusura

I passi alla fine di un grilling e alla fine di una fase di [§15](spec/v1/15-ordine-di-implementazione.md). [AGENTS.md](../AGENTS.md) rimanda qui.

## Alla fine di un grilling

Alla fine di ogni sessione di grilling, gli spunti di miglioria o di indagine emersi ma non adottati si registrano come issue con l'etichetta `futuro` e la milestone della sua fase (formato: `## Contesto`, link al ticket d'origine, riga 'Escluso dalla v1'), con una riga in Out of scope della mappa (issue #1).

Dopo la sotto-parte della spec (N.0), e dopo quella delle fixture se c'è, una sessione di **pre-volo** legge le caselle N.1… come il pre-volo della review (passo 3 qui sotto): raccoglie ogni scelta non scritta, prova i fatti che costano poco (il dump di una fixture appena salvata, `scripts/php` contro una classe PHP, LibreOffice headless) e mette tutte le domande in un solo `STOP domanda:` (decisione dell'utente, retrospettiva della Fase 9). Controlla anche che ogni casella con un dato nuovo riguardi un solo File Format ([AGENTS.md](../AGENTS.md)), e divide quelle che ne hanno di più. Accanto a ogni fatto provato su Excel o LibreOffice la casella dice `Fixture da salvare: …` ([CONTRIBUTING.md](../CONTRIBUTING.md), "Codice"). Il prompt è quello del pre-volo, con le caselle N.1–N.K.

## Alla fine di una fase

Alla fine di ogni fase di §15, prima di iniziare la successiva, si fanno quattro passi, in quest'ordine:

1. **Controllo su Linux**: `scripts/check --linux` su `main` aggiornato, in Ubuntu sotto WSL2 (in locale le PR si controllano su Windows; su Linux `scripts/check` lo esegue la CI). Un errore che c'è solo su Linux si corregge in una PR dedicata, come un bug della review.
2. **Code review**: la skill `mattpocock-skills:code-review` sull'intervallo di commit della fase, escluse fixture e documenti. Si fa in **due sessioni** (decisione dell'utente, retrospettiva della Fase 11): i gruppi della fase si dividono a metà, e ogni subagente riceve un gruppo, coi due assi, e ne scrive i punti in `.ralph/reviewN/<gruppo>.md` mentre li trova, con `Gruppo finito` come ultima riga; al più due subagenti insieme. Una sessione tagliata dal limite riparte dai gruppi senza quella riga. La seconda sessione legge tutti i file e scrive le caselle e le domande. Nell'asse Standards si correggono tutti i punti, smell compresi, non solo i bug (decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)). Nell'asse Spec, ogni comportamento del codice che la spec non descrive è un punto per l'utente. I bug si correggono in una PR dedicata; i punti discutibili sono domande per l'utente; le idee non adottate diventano issue `futuro`. Le correzioni vanno nel corpo dell'issue di tracciamento, una casella annidata sotto N.M per correzione, con i punti nominati per funzione e tipo (`modulo::funzione`, `Tipo::metodo`), la riga al massimo come aiuto (`:62`), e i test attesi: `  - [ ] **N.M R1** …`. Le correzioni sono un gruppo di caselle: un commit ciascuna sul branch `gruppo/N.M`, con una PR ogni 5–8 caselle ([AGENTS.md](../AGENTS.md)). `scripts/tick.py ISSUE "N.M R1" --commit SHA FILE` la spunta, con un passaggio che comincia con `**N.M R1 fatta**`, e N.M si spunta dopo l'ultima, col numero dell'ultima PR. Così il prompt di una correzione è solo `#<issue> N.M R1`.
3. **Pre-volo**: fra la review e le correzioni, una sessione legge le caselle aperte e raccoglie ogni scelta che non è scritta per intero: un nome, opzioni fra cui la casella non sceglie, un fatto che si verifica con l'oracolo. Un fatto lo prova dove costa poco (LibreOffice headless, `make-fixtures.ps1`, un test in WSL) e scrive nella domanda cosa ha visto, e nella casella `Fixture da salvare: …` per ogni fatto su Excel o LibreOffice. Elenca anche ciò che le caselle installano e ciò che chiede `sudo`, una conferma UAC, un permesso o un account, controlla cosa manca e lo chiede insieme alle domande. Non corregge nulla: finisce con tutte le domande insieme, nel ciclo automatico in `.ralph/domande.md` e uno solo `STOP domanda:`. Le risposte entrano nelle caselle come "Decisione dell'utente (N.M, K)" prima delle correzioni, così nessuna correzione si ferma su una scelta prevedibile. Lo stesso pre-volo si fa dopo un grilling, sulle caselle N.1… (sopra).
4. **Retrospettiva**: dopo le correzioni della review, la skill `mattpocock-skills:retro` sulle sessioni che hanno sviluppato la fase, cioè i log `.jsonl` di Claude Code di questo progetto (in `~/.claude/projects/`) che citano l'issue di tracciamento della fase. La skill la lancia l'utente con `/mattpocock-skills:retro`, o il ciclo automatico come prompt di una sessione nuova: l'agente non può invocarla. Le proposte vanno all'utente; quelle adottate vanno in una sola PR da `main`, fusa con `scripts/merge` (decisione dell'utente nelle retrospettive delle fasi 5 e 6), e le altre diventano issue `futuro`.

Nel ciclo automatico questi passi non aspettano l'utente: l'ultima casella della fase scrive `STOP fine fase: ` seguito dal prompt della code review, e `scripts/ralph.py` aggiorna `main`, fa il passo 1 e lancia la review; la prima sessione della review passa alla seconda, e la seconda al pre-volo, che finisce con le domande; dopo l'ultima correzione, un altro `STOP fine fase: ` col prompt della retrospettiva rifà il passo 1 e lancia il passo 4, che finisce con `STOP retro: ` e le proposte per l'utente. Le regole stanno in [scripts/ralph-prompt.md](../scripts/ralph-prompt.md), i prompt solo qui sotto.

## I prompt della code review e della retrospettiva

Prima della code review e prima della retrospettiva, l'agente dà all'utente (nel ciclo automatico li scrive in una riga dopo `STOP fine fase: `) due blocchi di codice separati, con i valori della fase già inseriti: la skill da sola, e il prompt da incollare dopo di lei. Se la skill e il prompt stanno in un solo blocco, incollandolo la skill non viene riconosciuta.

Code review:

```
/mattpocock-skills:code-review
```

```
Code review della Fase N (<formato>), issue di tracciamento #<issue>, sotto-parte N.M, sessione 1 di 2.
Gruppi di questa sessione: <N.1, N.2, …>; della seconda: <…>. Salta quelli il cui file in .ralph/reviewN/ finisce con «Gruppo finito».
Un subagente per gruppo, coi due assi, al più due insieme; ognuno scrive i punti in .ralph/reviewN/<gruppo>.md mentre li trova e chiude il file con «Gruppo finito».
Intervallo: <primo commit della fase>^..main, escluse fixture e documenti.
Prima scripts/check --linux su main aggiornato (nel ciclo automatico l'ha già fatto scripts/ralph.py), poi gli assi Standards e Spec come in docs/chiusura.md.
Un controllo in più: per ogni decisione delle caselle della fase che dice cosa fanno Excel o LibreOffice, trova la fixture e il test che lo provano; una senza prova è una casella di correzione.
Sessione 1: alla fine dai questo stesso prompt con "sessione 2 di 2" e i suoi gruppi (nel ciclo automatico in .ralph/next.md, con la skill davanti), senza scrivere caselle.
Sessione 2: alla fine leggi tutti i file di .ralph/reviewN/, dividi le correzioni in caselle, raggruppate per PR (5–8 ciascuna), poi scrivile come caselle N.M R1, N.M R2, … nel corpo di #<issue>, e poni le domande sulla spec una alla volta.
```

Pre-volo, un solo blocco perché non ha una skill (dopo un grilling: "caselle N.1–N.K" e il prompt della prima, #<issue> N.1):

```
Pre-volo della Fase N (<formato>), issue di tracciamento #<issue>, caselle N.M R1–N.M R<ultima>, come in docs/chiusura.md (passo 3).
Raccogli ogni scelta che le caselle aperte non scrivono per intero, prova con l'oracolo i fatti che costano poco, metti tutte le domande in coda in .ralph/domande.md e finisci con un solo STOP domanda:, col prompt della prima correzione, #<issue> N.M R1.
```

Retrospettiva:

```
/mattpocock-skills:retro
```

```
Retrospettiva della Fase N (<formato>), issue di tracciamento #<issue>, sotto-parte N.M.
Intervallo: <commit dopo la retro precedente>..<ultimo commit>, cioè le PR #<prima>–#<ultima>.
Sessioni: i log .jsonl di questo progetto in ~/.claude/projects/ dal <data> al <data> che citano #<issue>: il grilling #<grilling>, le sotto-parti, la code review e le sue correzioni.
Stesso formato della retro precedente (PR #<retro precedente>): cosa ha funzionato, cosa no, e le modifiche ad AGENTS.md, CONTRIBUTING.md, skill e script in una PR da main fusa con scripts/merge.
Alla fine: spunta N.M con scripts/tick.py e il commento di passaggio, chiudi #<issue>, chiudi con il link alla PR le issue della milestone fatte nella fase e sposta le altre nella milestone giusta, aggiorna la memoria e indica la fase successiva.
```
