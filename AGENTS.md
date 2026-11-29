# cellstream

Lettura e scrittura in streaming di csv, xls, xlsx e ods: un Core in Rust (`crates/cellstream`) e, più avanti, un Binding PHP.

## Clean-room

Si implementa solo dalle specifiche pubbliche ([ADR 0001](docs/adr/0001-clean-room-implementation.md)). Mai aprire il sorgente né i test di un'altra implementazione di fogli di calcolo (calamine, rust_xlsxwriter, PhpSpreadsheet, OpenSpout, LibreOffice, xlrd e simili), nemmeno per un confronto. Le loro issue, i changelog, la documentazione e i file di test usati come corpus si possono consultare.

## Dove stanno le cose

- [docs/spec/v1.md](docs/spec/v1.md): la spec, fonte di verità, un file per capitolo in `docs/spec/v1/` (§5 e §9 uno per sezione) e `v1.md` come indice. Una lacuna o una contraddizione è una domanda per l'utente, mai un'ipotesi. Ogni voce è una riga lunga: si legge una sezione con `python scripts/spec.py 9.2`, o solo le sue righe con una parola con `python scripts/spec.py 9.2 MulRk`; ogni riga stampata dice file e numero di riga.
- [GLOSSARY.md](GLOSSARY.md): i nomi pubblici usano questi termini così come sono.
- [docs/adr/](docs/adr/): le decisioni architetturali.
- [crates/cellstream/tests/files/excel/](crates/cellstream/tests/files/excel/README.md): le fixture salvate da Excel desktop e i fatti ricavati; in [libreoffice/](crates/cellstream/tests/files/libreoffice/README.md) le stesse xlsx convertite in ods da LibreOffice.
- [CONTRIBUTING.md](CONTRIBUTING.md): regole su codice, commit e SemVer. Da leggere prima di scrivere codice.
- `.specs/` nel clone principale: il testo delle specifiche pubbliche citate (ECMA-376, ODF 1.4 con i suoi schemi RelaxNG, dove `ODF-1.4-3.txt` è la Parte 3, [MS-*]), con la revisione nella prima riga; una sezione si trova con `grep -n "^2\.4\.265 " .specs/MS-XLS.txt`. Per citare si cerca qui prima di scaricare; se manca un file, `python scripts/fetch_specs.py`.

## File `.rs`

I `.rs` si modificano con Edit, un cambio per Edit, o con Write per un file nuovo: un hook rifiuta ogni riscrittura dalla shell (python, `sed -i`, heredoc).

## Implementazione a sotto-parti

Prima di scrivere il codice di una fase, o di qualsiasi lavoro grande, lo si divide nel maggior numero possibile di sotto-parti e si propone la divisione all'utente.

- **Una PR per sotto-parte**, aperta da `main` e fusa subito con `scripts/merge [PR]` dopo aver aperto la PR, che esegue `scripts/check` in locale sulla testa della PR (la CI di GitHub parte solo a mano). Mai PR impilate.
- **Un'issue di tracciamento** elenca le sotto-parti come caselle. Per riprendere, e prima di dire all'utente a che punto è il lavoro, `python scripts/status.py ISSUE`: una PR aperta o un branch avanti rispetto a `main` vogliono dire che un'altra sessione ci sta lavorando.
- **Alla fine di ogni sotto-parte**:
  - si scrive in un file il commento di passaggio, che comincia con `**<sottoparte> fatta**`, per esempio `**5.3 fatta**`: cosa è fatto, cosa viene dopo, quali trappole ci sono;
  - `python scripts/tick.py ISSUE SOTTOPARTE PR FILE` spunta la casella e pubblica il passaggio, e si rifiuta se un'altra sessione l'ha già fatto;
  - si aggiorna ciò che serve per riprendere in un'altra sessione, come la mappa o le issue `futuro`;
  - il messaggio all'utente finisce col prossimo punto da sviluppare: cosa, l'issue GitHub da cui riprendere (`#321 5.3`) e la skill di mattpocock-skills con cui farlo, quando una calza.
- **Lacune della spec**: una lacuna trovata scrivendo il codice ferma la sotto-parte. Si chiede all'utente con AskUserQuestion, oppure si apre un'issue `futuro`; la risposta entra nella spec nella stessa PR. Si fa il commit solo quando ogni lacuna ha una risposta.

## Chiusura

Alla fine di un grilling, e alla fine di una fase di [§15](docs/spec/v1/15-ordine-di-implementazione.md) prima di iniziare la successiva, si seguono i passi di [docs/chiusura.md](docs/chiusura.md).
