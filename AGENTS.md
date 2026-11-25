# cellstream

Lettura e scrittura in streaming di csv, xls, xlsx e ods: un Core in Rust (`crates/cellstream`) e, più avanti, un Binding PHP.

## Clean-room

Si implementa solo dalle specifiche pubbliche ([ADR 0001](docs/adr/0001-clean-room-implementation.md)). Mai aprire il sorgente né i test di un'altra implementazione di fogli di calcolo (calamine, rust_xlsxwriter, PhpSpreadsheet, OpenSpout, LibreOffice, xlrd e simili), nemmeno per un confronto. Le loro issue, i changelog, la documentazione e i file di test usati come corpus si possono consultare.

## Dove stanno le cose

- [docs/spec/v1.md](docs/spec/v1.md): la spec, fonte di verità. Una lacuna o una contraddizione è una domanda per l'utente, mai un'ipotesi. Ogni voce è una riga lunga: si legge una sezione con `python scripts/spec.py 9.2`, o solo le sue righe con una parola con `python scripts/spec.py 9.2 MulRk`.
- [GLOSSARY.md](GLOSSARY.md): i nomi pubblici usano questi termini così come sono.
- [docs/adr/](docs/adr/): le decisioni architetturali.
- [crates/cellstream/tests/files/excel/](crates/cellstream/tests/files/excel/README.md): le fixture salvate da Excel desktop e i fatti ricavati.
- [CONTRIBUTING.md](CONTRIBUTING.md): regole su codice, commit e SemVer. Da leggere prima di scrivere codice.
- `.specs/` nel clone principale: il testo delle specifiche pubbliche citate (ECMA-376, [MS-*]), con la revisione nella prima riga; una sezione si trova con `grep -n "^2\.4\.265 " .specs/MS-XLS.txt`. Per citare si cerca qui prima di scaricare; se manca un file, `python scripts/fetch_specs.py`.

## Alla fine di un grilling

Alla fine di ogni sessione di grilling, gli spunti di miglioria o di indagine emersi ma non adottati si registrano come issue con l'etichetta `futuro` (formato: `## Contesto`, link al ticket d'origine, riga 'Escluso dalla v1'), con una riga in Out of scope della mappa (issue #1).

## Implementazione a sotto-parti

Prima di scrivere il codice di una fase, o di qualsiasi lavoro grande, lo si divide nel maggior numero possibile di sotto-parti e si propone la divisione all'utente.

- **Una PR per sotto-parte**, aperta da `main` e fusa subito con `scripts/merge`, che esegue `scripts/check` in locale sulla testa della PR (la CI di GitHub parte solo a mano). Mai PR impilate.
- **Un'issue di tracciamento** elenca le sotto-parti come caselle. Per riprendere, e prima di dire all'utente a che punto è il lavoro, `python scripts/status.py ISSUE`: una PR aperta o un branch avanti rispetto a `main` vogliono dire che un'altra sessione ci sta lavorando.
- **Alla fine di ogni sotto-parte**:
  - si scrive in un file il commento di passaggio, che comincia con `**SOTTOPARTE fatta**`: cosa è fatto, cosa viene dopo, quali trappole ci sono;
  - `python scripts/tick.py ISSUE SOTTOPARTE PR FILE` spunta la casella e pubblica il passaggio, e si rifiuta se un'altra sessione l'ha già fatto;
  - si aggiorna ciò che serve per riprendere in un'altra sessione, come la mappa o le issue `futuro`.
- **Lacune della spec**: una lacuna trovata scrivendo il codice ferma la sotto-parte. Si chiede all'utente con AskUserQuestion, oppure si apre un'issue `futuro`; la risposta entra nella spec nella stessa PR. Si fa il commit solo quando ogni lacuna ha una risposta.

## Alla fine di una fase

Alla fine di ogni fase di [§15](docs/spec/v1.md#15-ordine-di-implementazione), prima di iniziare la successiva, si fanno tre passi, in quest'ordine:

1. **Controllo su Linux**: `scripts/check --linux` su `main` aggiornato, in Ubuntu sotto WSL2 (le PR si controllano solo su Windows). Un errore che c'è solo su Linux si corregge in una PR dedicata, come un bug della review.
2. **Code review**: la skill `mattpocock-skills:code-review` sull'intervallo di commit della fase, escluse fixture e documenti. Nell'asse Standards si correggono tutti i punti, smell compresi, non solo i bug (decisione dell'utente, [#296](https://github.com/zen-sol/cellstream/issues/296)). Nell'asse Spec, ogni comportamento del codice che la spec non descrive è un punto per l'utente. I bug si correggono in una PR dedicata; i punti discutibili sono domande per l'utente; le idee non adottate diventano issue `futuro`.
3. **Retrospettiva**: dopo le correzioni della review, la skill `mattpocock-skills:retro` sulle sessioni che hanno sviluppato la fase, cioè i log `.jsonl` di Claude Code di questo progetto (in `~/.claude/projects/`) che citano l'issue di tracciamento della fase. Le proposte vanno all'utente; quelle adottate si fanno con un'issue di tracciamento e una PR per ciascuna, le altre diventano issue `futuro`.
