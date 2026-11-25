# Passi di chiusura

I passi alla fine di un grilling e alla fine di una fase di [§15](spec/v1/15-ordine-di-implementazione.md). [AGENTS.md](../AGENTS.md) rimanda qui.

## Alla fine di un grilling

Alla fine di ogni sessione di grilling, gli spunti di miglioria o di indagine emersi ma non adottati si registrano come issue con l'etichetta `futuro` (formato: `## Contesto`, link al ticket d'origine, riga 'Escluso dalla v1'), con una riga in Out of scope della mappa (issue #1).

## Alla fine di una fase

Alla fine di ogni fase di §15, prima di iniziare la successiva, si fanno tre passi, in quest'ordine:

1. **Controllo su Linux**: `scripts/check --linux` su `main` aggiornato, in Ubuntu sotto WSL2 (le PR si controllano solo su Windows). Un errore che c'è solo su Linux si corregge in una PR dedicata, come un bug della review.
2. **Code review**: la skill `mattpocock-skills:code-review` sull'intervallo di commit della fase, escluse fixture e documenti. Nell'asse Standards si correggono tutti i punti, smell compresi, non solo i bug (decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)). Nell'asse Spec, ogni comportamento del codice che la spec non descrive è un punto per l'utente. I bug si correggono in una PR dedicata; i punti discutibili sono domande per l'utente; le idee non adottate diventano issue `futuro`.
3. **Retrospettiva**: dopo le correzioni della review, la skill `mattpocock-skills:retro` sulle sessioni che hanno sviluppato la fase, cioè i log `.jsonl` di Claude Code di questo progetto (in `~/.claude/projects/`) che citano l'issue di tracciamento della fase. La skill la lancia l'utente con `/mattpocock-skills:retro`: l'agente non può invocarla. Le proposte vanno all'utente; quelle adottate si fanno con un'issue di tracciamento e una PR per ciascuna, le altre diventano issue `futuro`.
