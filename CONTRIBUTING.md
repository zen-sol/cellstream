# Contribuire a cellstream

Qui ci sono solo le regole che nessun tool controlla. Ciò che impongono `Cargo.toml`, `clippy.toml`, `deny.toml` e la CI non si ripete.

## Fonti

- **La spec è la fonte di verità**: [docs/spec/v1.md](docs/spec/v1.md), un file per capitolo in `docs/spec/v1/`. Se il codice deve discostarsene, o se si trova una lacuna, la correzione della spec va nella stessa PR e la descrizione lo segnala. Le scelte difficili da ribaltare stanno negli [ADR](docs/adr/).
- **Clean-room** ([ADR 0001](docs/adr/0001-clean-room-implementation.md)): si implementa solo dalle specifiche pubbliche. Il sorgente e i test di altre implementazioni di fogli di calcolo non si leggono mai.

## Codice

- **Nomi**: i termini del [glossario](GLOSSARY.md) così come sono, mai i sinonimi elencati in _Avoid_. Le abbreviazioni delle specifiche (`sst`, `xf`, `biff`, `cfb`) si usano solo dentro il modulo del rispettivo File Format.
- **Citazioni**: il codice di un File Format cita la sezione della specifica che implementa (`// [MS-XLS] 2.4.265 SST`), e il suo test cita la stessa sezione.
- **TDD** per il codice che codifica o decodifica una specifica.
- **Un panic è sempre un bug di cellstream**, mai la conseguenza di un input. Un input malformato produce un `Error`, anche negli accessi per indice.
- **Conteggi letti dal file**: non sono mai affidabili e non si usano per preallocare. Passano per `checked_*` e `try_from`.
- **Memoria**: nessuna struttura cresce con il numero di righe. Ciò che cresce con il file è contato nel Memory Budget.
- **Output deterministico**: stesso input, stessi byte. Niente ordine da `HashMap`, niente date automatiche, niente nome dell'applicazione scritto di default.
- **Documentazione**: doc comment in inglese e un doctest per ogni tipo pubblico di primo livello.
- **Lingua**: codice, identificatori, doc comment, messaggi di errore e commit in inglese; spec, ADR, issue, descrizioni delle PR e questi documenti in italiano.

## Commit e PR

- [Conventional Commits](https://www.conventionalcommits.org/) in inglese. Lo scope è il File Format o l'area: `csv`, `xls`, `xlsx`, `ods`, `cfb`, `formula`, `model`, `memory`, `php`, `build`, `ci`, `docs`.
- Il CHANGELOG si genera dai commit con git-cliff: ci finiscono solo `feat`, `fix`, `perf` e `revert`, quindi il soggetto di questi commit deve avere senso per chi usa la libreria.
- Ogni modifica passa da un branch e da una PR verso `main`, anche quella di un agente. L'hook in `.githooks/` rifiuta i commit su `main`; si attiva una volta per clone con `git config core.hooksPath .githooks`.
- Prima del commit, `scripts/check` esegue gli stessi controlli della CI più `cargo doc`, e con `corpus/files/` presente anche il corpus; `scripts/merge` lo riesegue sulla testa della PR prima di fonderla, salvo che sia già passato su quello stesso albero, e a repo pubblico aspetta anche la CI di GitHub (`gh pr checks --watch`); nel ciclo TDD, `scripts/check test [argomenti di cargo test]`, che esegue prima `cargo fmt --check` e clippy come la CI, così i lint pedantic escono mentre si scrive il codice. Il commit di una casella di un gruppo (il branch `gruppo/N.M`, vedi AGENTS.md) passa solo `scripts/check test`; il check completo lo esegue `scripts/merge` sulla PR del gruppo.
- Alla fine di una fase, e in `scripts/merge` per la PR di un gruppo di caselle, `scripts/check --linux` esegue gli stessi controlli in Ubuntu 24.04 sotto WSL2, sul commit HEAD (le modifiche non committate restano fuori), in un clone in `~/cellstream` con una copia di `corpus/files/`. Si prepara una volta: `wsl --install -d Ubuntu-24.04` da amministratore; in Ubuntu `sudo apt install -y build-essential pkg-config`, [rustup](https://rustup.rs) con `--default-toolchain none` (la toolchain viene da `rust-toolchain.toml`) e `cargo install cargo-deny --locked`.
- Il Binding PHP (`crates/cellstream-php`) si compila su Linux, macOS e Windows, con un PHP non debug: `scripts/check` lo esclude dai passi di cargo e, se il branch o l'albero di lavoro toccano `crates/`, la build o `scripts/php`, esegue `scripts/php` e, su Windows, anche il passo `php-windows`. `scripts/php` copia con `rsync` l'albero di lavoro in `~/cellstream-php` sotto WSL e lì, per PHP 8.3 e 8.5, esegue clippy, la build, il caricamento dell'estensione e PHPUnit, poi PHPStan e PHP-CS-Fixer (PER-CS) una volta sola, con gli strumenti del `composer.json` di sviluppo in `crates/cellstream-php/` (non quello di PIE alla radice); nel ciclo TDD si lancia da solo. Si prepara una volta, in Ubuntu: il PPA `ondrej/php`, poi `sudo apt install -y php8.3-dev php8.5-dev php8.3-xml php8.5-xml php8.3-mbstring php8.5-mbstring composer clang rsync`.
- Il passo `php-windows` (`scripts/php --windows`) compila il Binding su Windows con la nightly di `rust-toolchain-windows` contro PHP 8.3 e 8.5 NTS x64, ed esegue clippy, `php -m` e PHPUnit; lo stub, PHPStan e PER-CS restano in WSL. Si prepara una volta con `powershell -ExecutionPolicy Bypass -File scripts/windows-php.ps1`, che installa in `%LOCALAPPDATA%\cellstream` PHP, i devel pack, Composer e la `libclang` di LLVM, senza elevazione, e la nightly con rustup. macOS, musl, arm64 e ZTS si provano solo nel notturno e sul tag, con `scripts/php --here`.
- `bench/` (§11) ha un suo `composer.json`, coi concorrenti fissati nel lock; `bench/vendor/` contiene il loro sorgente e un hook rifiuta Read, Grep e Glob lì dentro (clean-room). Se il branch o l'albero di lavoro toccano `bench/`, `scripts/bench` o il Binding (`crates/cellstream-php/`, perché l'adattatore `bench/src/CellStreamLibrary.php` usa l'API PHP e PHPStan legge lo stub), `scripts/check` esegue `scripts/bench`, che copia l'albero in `~/cellstream-bench` sotto WSL, compila l'estensione in release ed esegue con PHP 8.3 i test del generatore, dei runner della memoria e del tempo e del rapporto (`generator_test.php`, `memory_test.php`, `time_test.php`, `report_test.php`), PHPStan e PER-CS. `scripts/bench memory [--only=REGEX]` e `scripts/bench time [--only=REGEX]` lanciano il runner della memoria o del tempo e riportano il JSONL in `bench/results/`; i file letti restano in `bench/data/` sotto WSL. `scripts/bench report [--only=REGEX] [FILE...]` confronta i JSONL (per default tutti quelli di `bench/results/`) con le soglie di §11 ed esce con 1 se una soglia non passa; con `--only` decidono solo le soglie il cui nome corrisponde. Si prepara una volta, in Ubuntu: `sudo apt install -y php8.3-zip php8.3-gd`.
- I target di `fuzz/` (§12) si compilano con la nightly di `fuzz/rust-toolchain.toml`: se il branch o l'albero di lavoro toccano il Core, `fuzz/` o `scripts/fuzz`, `scripts/check` esegue `scripts/fuzz build`, che copia l'albero e `corpus/files/` in `~/cellstream-fuzz` sotto WSL. `scripts/fuzz run TARGET [argomenti di libFuzzer]` lancia un target con `-timeout=10`, per esempio `-max_total_time=3600`; corpus e crash restano lì, in `fuzz/corpus/` e `fuzz/artifacts/`. Si prepara una volta, in Ubuntu: `rustup toolchain install nightly-AAAA-MM-GG --profile minimal` con la data di `fuzz/rust-toolchain.toml` e `cargo install cargo-fuzz --locked`.

## SemVer

- Una versione sola per Core e Binding.
- Gli enum e le struct pubbliche del Core che possono crescere sono `#[non_exhaustive]`: aggiungere una variante o un campo non è una breaking change.
- Aggiungere un caso a un enum PHP non è una breaking change: il codice PHP che fa `match` su un enum di cellstream deve prevedere un ramo `default`.
