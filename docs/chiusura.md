# Passi di chiusura

I passi alla fine di un grilling e alla fine di una fase di [§15](spec/v1/15-ordine-di-implementazione.md). [AGENTS.md](../AGENTS.md) rimanda qui.

## Alla fine di un grilling

Alla fine di ogni sessione di grilling, gli spunti di miglioria o di indagine emersi ma non adottati si registrano come issue con l'etichetta `futuro` (formato: `## Contesto`, link al ticket d'origine, riga 'Escluso dalla v1'), con una riga in Out of scope della mappa (issue #1).

## Alla fine di una fase

Alla fine di ogni fase di §15, prima di iniziare la successiva, si fanno tre passi, in quest'ordine:

1. **Controllo su Linux**: `scripts/check --linux` su `main` aggiornato, in Ubuntu sotto WSL2 (le PR si controllano solo su Windows). Un errore che c'è solo su Linux si corregge in una PR dedicata, come un bug della review.
2. **Code review**: la skill `mattpocock-skills:code-review` sull'intervallo di commit della fase, escluse fixture e documenti. Nell'asse Standards si correggono tutti i punti, smell compresi, non solo i bug (decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)). Nell'asse Spec, ogni comportamento del codice che la spec non descrive è un punto per l'utente. I bug si correggono in una PR dedicata; i punti discutibili sono domande per l'utente; le idee non adottate diventano issue `futuro`. Le correzioni vanno nel corpo dell'issue di tracciamento, una casella annidata sotto N.M per PR, con i punti nominati per funzione e tipo (`modulo::funzione`, `Tipo::metodo`), la riga al massimo come aiuto (`:62`), e i test attesi: `  - [ ] **N.M R1** …`. `scripts/tick.py ISSUE "N.M R1" PR FILE` la spunta, con un passaggio che comincia con `**N.M R1 fatta**`, e N.M si spunta dopo l'ultima. Così il prompt di una correzione è solo `#<issue> N.M R1`.
3. **Retrospettiva**: dopo le correzioni della review, la skill `mattpocock-skills:retro` sulle sessioni che hanno sviluppato la fase, cioè i log `.jsonl` di Claude Code di questo progetto (in `~/.claude/projects/`) che citano l'issue di tracciamento della fase. La skill la lancia l'utente con `/mattpocock-skills:retro`: l'agente non può invocarla. Le proposte vanno all'utente; quelle adottate vanno in una sola PR da `main`, fusa con `scripts/merge` (decisione dell'utente nelle retrospettive delle fasi 5 e 6), e le altre diventano issue `futuro`.

## I prompt della code review e della retrospettiva

Prima della code review e prima della retrospettiva, l'agente dà all'utente due blocchi di codice separati, con i valori della fase già inseriti: la skill da sola, e il prompt da incollare dopo di lei. Se la skill e il prompt stanno in un solo blocco, incollandolo la skill non viene riconosciuta.

Code review:

```
/mattpocock-skills:code-review
```

```
Code review della Fase N (<formato>), issue di tracciamento #<issue>, sotto-parte N.M.
Intervallo: <primo commit della fase>^..main, escluse fixture e documenti.
Prima scripts/check --linux su main aggiornato, poi gli assi Standards e Spec come in docs/chiusura.md.
Alla fine proponi la divisione delle correzioni in PR da main, poi scrivile come caselle N.M R1, N.M R2, … nel corpo di #<issue>, e poni le domande sulla spec una alla volta.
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
Alla fine: spunta N.M con scripts/tick.py e il commento di passaggio, chiudi #<issue>, aggiorna la memoria e indica la fase successiva.
```
