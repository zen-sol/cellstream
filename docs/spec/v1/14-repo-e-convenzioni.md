## 14. Repo e convenzioni

([Organizzazione del repo e delle crate](https://github.com/zen-sol/cellstream/issues/25), [Convenzioni di scrittura del codice](https://github.com/zen-sol/cellstream/issues/16))

```
Cargo.toml              workspace (crates/*, xtask), rust-toolchain.toml, deny.toml, cliff.toml
composer.json           solo metadati PIE
crates/cellstream/      Core: src/, tests/ (integrazione, memory.rs), tests/files/ (file nostri)
crates/cellstream-php/  Binding: src/, config.m4, Makefile.frag, cellstream.stub.php, stubs/ (pacchetto Composer degli stub, §13), tests/ (PHPUnit), composer.json di sviluppo
xtask/                  script di servizio
corpus/manifest.toml    manifesto; corpus/files/ ignorata
fuzz/                   cargo-fuzz, fuori dal workspace
bench/                  runner e generatore PHP, con il proprio composer.json
docs/adr/, docs/spec/, GLOSSARY.md, CONTRIBUTING.md, AGENTS.md, CLAUDE.md
```

- **Documenti**: `CONTRIBUTING.md` in italiano con le regole che nessun tool controlla, compresa la policy di SemVer (aggiungere un caso a un enum PHP non è breaking; gli enum Rust che possono crescere sono `#[non_exhaustive]`). `AGENTS.md` breve: clean-room, glossario, dove stanno le cose, la regola sugli spunti `futuro` alla fine di ogni grilling, rimando a `CONTRIBUTING.md`. `CLAUDE.md` = `@AGENTS.md`.
- **Rust**: edizione 2024; rustfmt di default; clippy `all` + `pedantic` con `-D warnings`, eccezioni in `[workspace.lints]`, deroghe locali con `#[expect(..., reason = "...")]`; `#![forbid(unsafe_code)]` nel Core (`unsafe` solo nel Binding, con `// SAFETY:`); deny su `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented` fuori dai test; `#![deny(missing_docs)]` con doc comment in inglese e un doctest per ogni tipo pubblico di primo livello. Moduli profondi, nessun limite di righe.
- **Nomi**: i termini del glossario così come sono; abbreviazioni delle specifiche (`sst`, `xf`, `biff`, `cfb`) solo dentro il modulo del rispettivo formato.
- **PHP**: PER-CS 2.0 con PHP-CS-Fixer, PHPStan al livello massimo con lo stub. Lo stub `cellstream.stub.php` si scrive a mano (docblock in inglese, generici, `final`); `cargo xtask stub --check`, in WSL, ne confronta la forma (classi, metodi, parametri con nomi, tipi e default, proprietà, enum) con quella generata da `cargo php stubs`, che gira solo su Linux e non produce generici né `final`; ogni differenza è un errore, salvo il default `null` che `cargo php stubs` dà anche a un parametro nullable obbligatorio (`?int $headerRow` di `Export`), controllato da PHPUnit ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q16). cargo-php è fissato a `0.2.3`, la versione che legge la descrizione del modulo di ext-php-rs `0.16.5`, e `scripts/php` lo installa in `target/tools`. Il confronto ignora docblock, corpi, `final` e `readonly` sulla classe; ogni proprietà d'istanza dello stub generato conta come `readonly`, senza il default `= null` che cargo-php le dà se è nullable, perché i setter del Binding lanciano tutti l'`\Error` di PHP (§7.2, 9.7); un parametro promosso del costruttore conta anche come proprietà, come lo dichiara lo stub generato (7.3). Lo stub generato ripete in ogni classe i metodi delle sue interfacce, quello a mano no, e il confronto li toglie; ignora anche `CellStream\Internal\`, che c'è solo con la feature `test-hooks` (§7.3). cargo-php carica l'estensione senza PHP e definisce un simbolo nullo solo per i binding di ext-php-rs: per quelli aggiunti da `.cargo/config.toml` `scripts/php` compila con clang una libreria di simboli nulli e la passa con `LD_PRELOAD` (7.5).
- **Commit**: Conventional Commits in inglese, scope = File Format o area.
