# cellstream

Lettura e scrittura in streaming di csv, xls, xlsx e ods: un Core in Rust (`crates/cellstream`) e, più avanti, un Binding PHP.

## Clean-room

Si implementa solo dalle specifiche pubbliche ([ADR 0001](docs/adr/0001-clean-room-implementation.md)). Mai aprire il sorgente né i test di un'altra implementazione di fogli di calcolo (calamine, rust_xlsxwriter, PhpSpreadsheet, OpenSpout, LibreOffice, xlrd e simili), nemmeno per un confronto. Le loro issue, i changelog, la documentazione e i file di test usati come corpus si possono consultare.

## Dove stanno le cose

- [docs/spec/v1.md](docs/spec/v1.md): la spec, fonte di verità. Una lacuna o una contraddizione è una domanda per l'utente, mai un'ipotesi.
- [GLOSSARY.md](GLOSSARY.md): i nomi pubblici usano questi termini così come sono.
- [docs/adr/](docs/adr/): le decisioni architetturali.
- [crates/cellstream/tests/files/excel/](crates/cellstream/tests/files/excel/README.md): le fixture salvate da Excel desktop e i fatti ricavati.
- [CONTRIBUTING.md](CONTRIBUTING.md): regole su codice, commit e SemVer. Da leggere prima di scrivere codice.

## Alla fine di un grilling

Alla fine di ogni sessione di grilling, gli spunti di miglioria o di indagine emersi ma non adottati si registrano come issue con l'etichetta `futuro` (formato: `## Contesto`, link al ticket d'origine, riga 'Escluso dalla v1'), con una riga in Out of scope della mappa (issue #1).

## Alla fine di una fase

Alla fine di ogni fase di [§15](docs/spec/v1.md#15-ordine-di-implementazione), prima di iniziare la successiva, si lancia la skill `code-review` a livello `high` sull'intervallo di commit della fase, escluse fixture e documenti. I bug si correggono in una PR dedicata; i punti discutibili sono domande per l'utente; le idee non adottate diventano issue `futuro`. Mai `max` o `ultra` senza una richiesta esplicita dell'utente.
