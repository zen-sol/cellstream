## 13. CI/CD, rilascio e distribuzione

([Pipeline CI/CD e processo di rilascio](https://github.com/zen-sol/cellstream/issues/18), [Distribuzione di un'estensione PHP precompilata](https://github.com/zen-sol/cellstream/issues/5))

- **GitHub Actions**, spending limit a 0 €. Repo privato fino al primo rilascio, che lo rende pubblico **prima** del tag.
- **Fase privata**: PR e push su `main` solo su Linux x86_64 glibc (~10 minuti): rustfmt, clippy pedantic, test, suite con budget minuscolo, PHPUnit con PHP 8.3 e 8.5 NTS, oracoli, PHPStan, PER-CS, `cargo-deny`, test con l'allocatore contatore. Settimanale: musl, aarch64 (solo compilazione), fuzzing ~5 minuti per lettore, RSS informativo. Manuale: macOS arm64.
- **Fase pubblica**: in più build di sola compilazione su macOS e Windows a ogni PR; notturno con la matrice di 36 build, fuzzing ~10 minuti e RSS; ruleset con CI verde obbligatoria.
- **Versione unica** SemVer per Core e Binding, `0.x` fino alla spec della v1, poi `1.0.0`. Pulsante "Rilascio": `git-cliff` calcola la versione dai Conventional Commits, aggiorna `Cargo.toml`, `composer.json`, `CHANGELOG.md`, crea commit e tag.
- **Il tag** avvia la matrice completa e i controlli bloccanti di memoria e tempo, poi crea una GitHub Release **in bozza** con i binari, `SHA256SUMS`, attestazioni di provenienza e lo stub PHP. La pubblicazione (crates.io via OIDC, webhook di Packagist) è un clic manuale dopo l'issue RC.
- **PIE**: pacchetto Packagist `cellstream/cellstream`, `composer.json` minimo alla radice (`"type": "php-ext"`, `download-url-method` con binari precompilati e fallback da sorgente con `config.m4` + `Makefile.frag`). Nomi degli asset secondo lo schema del codice di PIE (Windows: `php_cellstream-{tag}-{8.x}-{ts|nts}-{vs16|vs17}-x86_64.zip`). Ogni artefatto si carica con `php -m` e si prova con un vero `pie install`; baseline glibc 2.35.
- **Manutenzione**: `rust-toolchain.toml` con stable e nightly per Windows fissate; `rust-version` = stable fissata; Dependabot settimanale (ext-php-rs esclusa); gli agenti lavorano su un branch e aprono una PR.
