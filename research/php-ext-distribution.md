# Distribuzione di un'estensione PHP precompilata

Ricerca per la issue #5. Data: 2026-11-17.

**Domanda.** Come si distribuisce oggi un'estensione PHP nativa scritta in Rust (il Binding PHP di cellstream), così che l'utente la installi senza toolchain Rust? Quale matrice di build serve per PHP 8.3+ su Linux x86_64/aarch64 (glibc e musl), macOS arm64 e Windows x64 (NTS e ZTS)?

**Risposta breve.** Il canale è **PIE** con `download-url-method: ["pre-packaged-binary", "composer-default"]`, il pacchetto registrato su Packagist e un asset zip per ogni combinazione piattaforma × PHP minor × thread safety allegato alla GitHub Release. Su Windows i binari precompilati sono obbligatori: PIE non compila mai su Windows. PECL è deprecato. Docker e i pacchetti di distribuzione non richiedono un canale a parte, perché PIE funziona già dentro le immagini Docker ufficiali. La matrice è di 6 piattaforme × 2 modalità (NTS/ZTS) × 3 minor (8.3, 8.4, 8.5) = **36 build** per release, che diventano 48 quando esce PHP 8.6.

Nessuna fonte consultata è il codice di una libreria di fogli di calcolo (ADR 0001). Ho letto il codice di PIE e i workflow di CI di estensioni Rust non legate ai fogli di calcolo.

---

## 1. Panorama dei canali

### PIE (PHP Installer for Extensions): il canale ufficiale

- È l'installatore ufficiale. L'RFC *Recommend PIE and deprecate PECL* è stato **accettato** con 36 sì, 0 no e 5 astenuti (voto chiuso il 2025-09-20). PIE diventa il metodo raccomandato e PECL è "formally deprecated as the recommended installation method". Non c'è una data di rimozione. Fonte: <https://wiki.php.net/rfc/adopt_pie_deprecate_pecl>
- PIE si basa su Composer. L'estensione ha un `composer.json` con `"type": "php-ext"` e sezione `php-ext`, e si registra su Packagist come un normale pacchetto. Le release corrispondono ai tag Git. Fonte: [docs/extension-maintainers.md](https://github.com/php/pie/blob/main/docs/extension-maintainers.md)
- Versioni: la 1.5.5 è la stabile (30 ottobre 2026), la 1.6.0-rc.5 è uscita il 17 novembre 2026. Il supporto `pre-packaged-binary` è arrivato con la **1.4.0** (8 aprile 2026, PR #489), insieme alla distribuzione separata di binari musl e glibc (PR #545). Fonte: <https://github.com/php/pie/releases/tag/1.4.0>
- Per eseguire PIE serve PHP 8.1+, ma PIE installa anche per altre versioni con `--with-php-config` / `--with-php-path`. Fonte: [docs/usage.md](https://github.com/php/pie/blob/main/docs/usage.md)
- Dopo l'installazione PIE abilita l'estensione da solo (con `phpenmod`, con `docker-php-ext-enable`, nella directory degli ini aggiuntivi o in `php.ini`). Fonte: docs/usage.md, sezione "Configuring the INI file".

#### Come PIE sceglie il binario (Linux, macOS, BSD)

`download-url-method` accetta una lista: `composer-default` (sorgenti, poi `phpize && ./configure && make`), `pre-packaged-source` e `pre-packaged-binary`. La documentazione raccomanda `["pre-packaged-binary", "composer-default"]`: se il binario manca, PIE ricade sulla compilazione da sorgente. Fonte: [extension-maintainers.md § download-url-method](https://github.com/php/pie/blob/main/docs/extension-maintainers.md#download-url-method)

Lo schema esatto dei nomi è nel codice, in [`src/Platform/PrePackagedBinaryAssetName.php`](https://github.com/php/pie/blob/main/src/Platform/PrePackagedBinaryAssetName.php):

```
php_{ext}-{version}_php{maj.min}-{arch}-{os}-{libc}[-debug][-zts|-nts].{zip|tgz}
```

- `{version}` è la *pretty version* di Composer, cioè il tag così com'è scritto (`v1.2.0` oppure `1.2.0`). Vedi `Package::fromComposerCompletePackage`, che usa `getPrettyVersion()`. Il nome dell'asset deve quindi usare **la stringa esatta del tag**.
- `{arch}`: `x86_64`, `arm64` o `x86`. `aarch64` viene normalizzato in `arm64` ([Architecture.php](https://github.com/php/pie/blob/main/src/Platform/Architecture.php)).
- `{os}`: `linux`, `darwin`, `windows`, `bsd`, `solaris` o `unknown` ([OperatingSystemFamily.php](https://github.com/php/pie/blob/main/src/Platform/OperatingSystemFamily.php)).
- `{libc}`: `glibc`, `musl` o `bsdlibc` ([LibcFlavour.php](https://github.com/php/pie/blob/main/src/Platform/LibcFlavour.php)). La rilevazione è euristica. Se nel PATH c'è `otool`, PIE sceglie `bsdlibc`, ed è il caso di macOS. Altrimenti esegue `ldd /bin/ls` e sceglie `musl` se l'output contiene "musl", `glibc` in tutti gli altri casi.
- Il suffisso NTS è facoltativo: PIE prova sia `…-glibc.zip` sia `…-glibc-nts.zip`. ZTS richiede sempre `-zts`.
- Solo su Linux, PIE prova anche un fallback **`anylibc`**, pensato per un binario unico compatibile con glibc e musl. Il fallback c'è nel codice ma non nella documentazione.

#### Windows

- PIE **non compila su Windows**: "you must publish pre-built DLLs, as PIE does not currently support building DLLs on the fly". Gli asset devono stare su una **GitHub Release** ("only GitHub is supported at the moment"). Fonte: [extension-maintainers.md § Windows Support](https://github.com/php/pie/blob/main/docs/extension-maintainers.md#windows-support)
- Lo schema dei nomi è diverso da quello delle altre piattaforme: `php_{ext}-{tag}-{maj.min}-{ts|nts}-{compiler}-{arch}.zip`, e lo zip contiene una DLL con lo stesso nome base. Il codice accetta anche l'ordine `{compiler}-{ts|nts}`. Fonte: [WindowsExtensionAssetName.php](https://github.com/php/pie/blob/main/src/Platform/WindowsExtensionAssetName.php)
- Il compilatore dipende dal minor di PHP. Sul sito di download ufficiale 8.3 usa `vs16`, 8.4 e 8.5 usano `vs17`, e 8.6.0RC7 usa `vs18`. Fonti: <https://downloads.php.net/~windows/releases/>, <https://downloads.php.net/~windows/releases/archives/>, <https://downloads.php.net/~windows/qa/>. PHP ufficiale per Windows esiste solo per x64 e x86, non per arm64: <https://www.php.net/downloads.php?os=windows>
- L'action consigliata `php/php-windows-builder` compila attraverso `config.w32`, quindi è pensata per estensioni in C. Un'estensione Rust deve generare e nominare gli asset da sé (vedi §3).

#### Strumenti ufficiali per la CI

- [`php/pie-ext-binary-builder`](https://github.com/php/pie-ext-binary-builder) (v0.0.2, creato a gennaio 2026) compila con `phpize`/`configure`, crea lo zip con il nome corretto e lo carica sulla release. Funziona solo su Linux e macOS. Se le release del repo sono *immutable*, la release deve essere in bozza.
- PIE **non verifica** le attestazioni dei binari delle estensioni. Il codice di attestazione (`src/SelfManage/Verify/*`) serve solo a `pie self-verify` e `self-update`. Integrità e provenienza restano a carico nostro.

### PECL

È deprecato. La home di pecl.php.net dice "PECL is deprecated. PHP Installer for Extensions (PIE) is the replacement for PECL. We recommend publishing your extension using PIE instead." (<https://pecl.php.net/>). PECL distribuiva solo sorgenti per Unix: su Linux e macOS l'utente avrebbe dovuto avere Rust installato. **Da escludere.**

### Immagini Docker

- PIE ha una documentazione specifica per Docker. Pubblica l'immagine `ghcr.io/php/pie:bin`, da montare in fase di build con `RUN --mount=type=bind,from=ghcr.io/php/pie:bin,...` e poi `pie install vendor/ext`. Nelle immagini ufficiali `php:` abilita l'estensione con `docker-php-ext-enable`. Fonte: [usage.md § Docker installation](https://github.com/php/pie/blob/main/docs/usage.md#docker-installation)
- Le immagini ufficiali `php:` esistono in varianti Debian (glibc) e Alpine (musl), sia NTS (`cli`, `fpm`) sia ZTS (`zts`). [biscuit-php](https://github.com/ptondereau/biscuit-php/blob/main/.github/workflows/release.yml) le usa come ambiente di build e di verifica per musl (`php:8.x-cli-alpine`, `php:8.x-zts-alpine`). Se la matrice copre glibc e musl, quindi, **Docker non ha bisogno di un'immagine nostra**.
- [`mlocati/docker-php-extension-installer`](https://github.com/mlocati/docker-php-extension-installer) installa estensioni da sorgente PECL (`package.xml`). Non è un canale utile per binari Rust.

### Pacchetti di distribuzione

deb.sury.org (Debian/Ubuntu), Remi (RHEL/Fedora) e il tap Homebrew `shivammathur/extensions` sono mantenuti da terzi, che li compilano da sorgente con le proprie regole. Non sono un canale che controlliamo, e per una libreria nuova non conviene puntarci all'inizio. PIE sa già abilitare l'estensione sui PHP di sury (`phpenmod`). Da rivalutare se arriveranno richieste.

---

## 2. Vincoli tecnici di un'estensione Rust

- **L'ABI è legato a minor di PHP, ZTS/NTS e debug.** Lo dimostra lo stesso schema dei nomi di PIE: `php{maj.min}`, `-zts`, `-debug`. Ogni combinazione richiede un binario diverso.
- **ext-php-rs** ([README](https://github.com/extphprs/ext-php-rs#requirements), v0.16.5 del 17 novembre 2026):
  - supporta PHP ≥ 8.1, Linux, macOS e Windows, e richiede **clang/libclang** per bindgen;
  - su **musl** occorrono `-C target-feature=-crt-static` (un cdylib non si può collegare staticamente) e libclang da apk;
  - su **Windows** serve **Rust nightly** (la convenzione di chiamata `vectorcall` è instabile), PHP deve provenire da windows.php.net e si consiglia `rust-lld` come linker;
  - il binario incorpora gli header del PHP con cui è stato compilato, quindi va compilato **contro il PHP di destinazione**. Il cross-compile puro non basta: servono gli header e il `php_config.h` della variante ZTS o NTS giusta.
- **PHPER**, l'alternativa ([README](https://github.com/phper-framework/phper)), **non supporta Windows**. Per il nostro target è un argomento in più a favore di ext-php-rs.
- `cargo php install` installa l'estensione nel PHP locale ma richiede la toolchain Rust. Va bene per noi sviluppatori, non per gli utenti ([guida cargo-php](https://github.com/extphprs/ext-php-rs/blob/main/guide/src/getting-started/cargo-php.md)).
- **Il fallback da sorgente con PIE** (`composer-default`) esegue `phpize && ./configure && make`. Un'estensione Rust ha quindi bisogno di un `config.m4` che cerchi `cargo` e di un `Makefile.frag` che lanci `cargo build`. Lindera fa così ([lindera-php/config.m4](https://github.com/lindera/lindera/blob/main/lindera-php/config.m4)): niente `PHP_NEW_EXTENSION`, ricerca di `cargo` in `PATH` e `~/.cargo/bin`, e passaggio di `PHP_CONFIG` a ext-php-rs. Il fallback serve solo a chi ha Rust installato (macOS Intel, FreeBSD, build debug). L'utente normale non ci arriva mai.
- **Baseline glibc.** Il `.so` richiede i simboli `GLIBC_x.y` della macchina su cui è stato compilato. Lindera compila su `ubuntu-22.04` e in CI controlla con `objdump -T` che il simbolo più alto sia ≤ 2.35 (Ubuntu 22.04, Debian 12). Controlla anche che i `NEEDED` siano solo libc/libm/libgcc_s ([release.yml di lindera](https://github.com/lindera/lindera/blob/main/.github/workflows/release.yml), job `build-php-binaries`). Per una baseline più bassa (per esempio 2.28, cioè RHEL 8) bisogna compilare in un container più vecchio. `cargo-zigbuild` può fissare la versione di glibc con un suffisso sul target (`--target x86_64-unknown-linux-gnu.2.28`), ma con alcune avvertenze ([README cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild#specify-glibc-version)).
- **Runner GitHub.** `ubuntu-24.04-arm`/`ubuntu-22.04-arm`, `macos-latest` (arm64) e `windows-latest` sono disponibili anche per i repository **privati**, ma consumano i minuti inclusi nel piano, e i runner arm Linux privati hanno 2 vCPU invece di 4 ([docs GitHub](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)). Su arm64 nativo non serve cross-compilare.

---

## 3. Come fanno i progetti Rust-to-PHP esistenti

Ho cercato su GitHub i `composer.json` che dichiarano `pre-packaged-binary` e i workflow che producono asset `bsdlibc`. Esempi rilevanti:

| Progetto | Linguaggio | Matrice pubblicata (ultima release) | Note |
|---|---|---|---|
| [ptondereau/biscuit-php](https://github.com/ptondereau/biscuit-php) v0.8.1 | Rust (ext-php-rs) | PHP 8.1–8.5 × {NTS, ZTS} × {linux x86_64/arm64 glibc, linux x86_64/arm64 musl, darwin arm64, windows x86_64 vs16/vs17} = 60 zip | **È il modello più vicino al nostro target.** Musl si compila dentro `php:X-{cli,zts}-alpine`. Windows usa nightly e `setup-php` con `phpts`. Un job `verify-*` carica ogni binario con `php -dextension=… -m` prima della release. [Workflow](https://github.com/ptondereau/biscuit-php/blob/main/.github/workflows/release.yml) |
| [lindera/lindera](https://github.com/lindera/lindera) v6.2.0 | Rust (ext-php-rs) | PHP 8.1–8.5 × {NTS, ZTS} × {linux x86_64/arm64 glibc, darwin arm64} | Esclude Windows (`os-families-exclude`) e musl, che ricadono sulla build da sorgente. Compila **attraverso phpize**, la stessa strada di PIE, e verifica la baseline glibc 2.35. Per macOS Intel non pubblica binari perché setup-php non ha bottle x86_64 per tutte le versioni. |
| [extphprs/grpc-php-rs](https://github.com/extphprs/grpc-php-rs) v0.4.0 | Rust (organizzazione ext-php-rs) | linux glibc+musl NTS/ZTS, darwin arm64 NTS, windows | L'asset Windows si chiama `php_grpc-v0.4.0_php8.3-x86_64-windows.zip`, che **non corrisponde** allo schema Windows di PIE: in pratica PIE non lo trova. È un errore da non ripetere. |
| [xberg-io/html-to-markdown](https://github.com/xberg-io/html-to-markdown) v3.22.2 | Rust | 8.3–8.5 NTS × {linux glibc x86_64/arm64, darwin arm64, windows vs16/vs17} | Usa `.tgz` più `.sha256` per ogni asset. Solo `pre-packaged-binary`, senza fallback. |
| [apache/iggy](https://github.com/apache/iggy/blob/master/foreign/php/composer.json) (iggy-php) | Rust | — | `support-zts: false`. Pre-packaged con fallback. |
| [flow-php/arrow-ext](https://github.com/flow-php/flow/blob/1.x/src/extension/arrow-ext/composer.json) | Rust | — | Esclude Windows. In CI esegue un test `pie install` da un repository `path` locale. |
| [phpstan/turbo-ext](https://github.com/phpstan/turbo-ext) 2.3.6 | C (riferimento di matrice) | 8.2–8.6 × tutte le piattaforme, inclusi `vs18` per 8.6 e musl | Mostra la matrice completa che un progetto importante pubblica oggi. |

Ne ricavo tre schemi ricorrenti:

1. Si compila **nativamente su ogni runner**, senza cross-compile: `ubuntu-*`, `ubuntu-*-arm`, `macos-latest`, `windows-latest`, e container Alpine per musl. PHP si installa con `shivammathur/setup-php` usando `env: phpts: ts|nts`.
2. Si rinomina `lib<nome>.so` / `.dylib` in `<ext>.so` (anche su macOS l'estensione dentro lo zip è un `.so`) e si crea lo zip con il nome che PIE si aspetta. Su Windows si mette nello zip la DLL rinominata `php_{ext}-{tag}-{maj.min}-{ts}-{vsNN}-x86_64.dll`.
3. Prima di pubblicare la release, si carica ogni binario in un PHP pulito della stessa variante (`php -n -dextension=… -m`).

---

## 4. Matrice di build consigliata

PHP 8.3, 8.4 e 8.5 sono i minor supportati oggi (<https://www.php.net/supported-versions.php>). PHP 8.6 è alla RC7: si aggiunge alla matrice appena esce in GA.

| # | Piattaforma | Runner / ambiente | Target Rust | Toolchain | Nome asset (esempio con tag `v0.1.0`, PHP 8.4) |
|---|---|---|---|---|---|
| 1 | Linux x86_64 glibc | `ubuntu-22.04` + setup-php | `x86_64-unknown-linux-gnu` | stable | `php_cellstream-v0.1.0_php8.4-x86_64-linux-glibc-{nts,zts}.zip` |
| 2 | Linux arm64 glibc | `ubuntu-22.04-arm` + setup-php | `aarch64-unknown-linux-gnu` | stable | `php_cellstream-v0.1.0_php8.4-arm64-linux-glibc-{nts,zts}.zip` |
| 3 | Linux x86_64 musl | container `php:8.4-{cli,zts}-alpine` | target nativo (musl) con `-C target-feature=-crt-static` | stable | `php_cellstream-v0.1.0_php8.4-x86_64-linux-musl-{nts,zts}.zip` |
| 4 | Linux arm64 musl | `ubuntu-24.04-arm` + container `php:8.4-{cli,zts}-alpine` | come sopra | stable | `php_cellstream-v0.1.0_php8.4-arm64-linux-musl-{nts,zts}.zip` |
| 5 | macOS arm64 | `macos-latest` + setup-php | `aarch64-apple-darwin` | stable | `php_cellstream-v0.1.0_php8.4-arm64-darwin-bsdlibc-{nts,zts}.zip` |
| 6 | Windows x64 | `windows-latest` + setup-php | `x86_64-pc-windows-msvc` | **nightly** (vectorcall) | `php_cellstream-v0.1.0-8.4-{nts,ts}-vs17-x86_64.zip` (8.3 → `vs16`, 8.6 → `vs18`) |

**Totale: 6 × 2 × 3 = 36 artefatti per release (48 con PHP 8.6).** Build debug e macOS x86_64 sono esclusi e passano al fallback da sorgente. Windows arm64 è escluso perché non esiste un PHP ufficiale per quella piattaforma.

Verifiche obbligatorie in CI, una per artefatto:
- `php -n -dextension=./cellstream.so -m | grep -x cellstream` su un PHP della stessa variante. Per musl il controllo gira nel container Alpine.
- Linux: `objdump -T` per controllare che il simbolo GLIBC più alto sia ≤ la baseline scelta, e `objdump -p` per controllare che i `NEEDED` siano solo librerie di sistema.
- macOS: `otool -L` per escludere librerie di Homebrew.
- Confronto tra la versione riportata dall'estensione e il tag.

`composer.json` minimo:

```json
{
  "name": "cellstream/cellstream-ext",
  "type": "php-ext",
  "require": { "php": ">=8.3" },
  "php-ext": {
    "extension-name": "cellstream",
    "support-zts": true,
    "support-nts": true,
    "download-url-method": ["pre-packaged-binary", "composer-default"]
  }
}
```

Il nome del pacchetto Composer **non può coincidere** con quello di un eventuale pacchetto PHP userland, per esempio uno con gli stub (regola di extension-maintainers.md). Per questo qui il nome è `-ext`.

---

## 5. Raccomandazione

1. **Usare PIE come unico canale ufficiale**, con `["pre-packaged-binary", "composer-default"]`, il pacchetto su Packagist e gli asset sulla GitHub Release del tag. PECL è deprecato e non offre binari. Docker si copre con `pie install` dentro le immagini ufficiali. I pacchetti di distribuzione restano a terzi. Nella documentazione utente basta un comando: `pie install cellstream/cellstream-ext`.
2. **Pubblicare l'intera matrice del §4**: 36 build, una per runner nativo, senza cross-compile. Il modello è il workflow di biscuit-php, a cui aggiungere le verifiche di lindera (baseline glibc, `NEEDED`, `otool -L`, versione). Scrivere noi i nomi degli asset e **testarli contro le regole di PIE**: un job finale esegue un vero `pie install` dalla release in bozza su almeno glibc, musl, macOS e Windows. Lo stesso errore di nomenclatura di grpc-php-rs su Windows passa inosservato senza questo test.
3. **Mantenere il fallback da sorgente** con `config.m4` + `Makefile.frag` che lancia `cargo build`, sul modello di lindera. Costa poco, copre macOS Intel, BSD e le build debug, e permette di testare in CI la stessa strada che segue PIE. Su Windows il fallback non esiste, quindi lì l'asset deve sempre esserci.
4. **Baseline glibc 2.35** (build su `ubuntu-22.04`) all'inizio, con verifica in CI. Va abbassata (container più vecchio o cargo-zigbuild `.2.28`) solo se arrivano richieste concrete per RHEL 8 o Debian 11.
5. **Provenienza**: PIE non verifica gli asset, quindi conviene aggiungere `actions/attest-build-provenance` (verificabile dall'utente con `gh attestation verify`) e un `.sha256` per ogni asset, come fa html-to-markdown. Con le release immutabili, gli asset si caricano su una release in **bozza** e la si pubblica solo alla fine.
6. **Condizione preliminare: il repository (o almeno un repository delle release) deve essere pubblico.** PIE scarica gli asset dalle GitHub Release e risolve il pacchetto da Packagist. Con il repo privato servirebbe Private Packagist più l'autenticazione degli utenti. Decidiamo prima del primo rilascio se rendere pubblico `cellstream` o creare un repo di sole release.
7. Conseguenza sulla scelta del framework di Binding: Windows è nel target, quindi serve **ext-php-rs** (PHPER non supporta Windows), e la CI Windows deve usare **Rust nightly** finché `abi_vectorcall` non diventa stabile. La toolchain nightly va fissata a una data (`nightly-YYYY-MM-DD`) per avere build riproducibili.

## Fonti primarie

- PIE, documentazione per i maintainer: <https://github.com/php/pie/blob/main/docs/extension-maintainers.md>
- PIE, documentazione d'uso (prerequisiti, Docker, ini): <https://github.com/php/pie/blob/main/docs/usage.md>
- PIE, codice dei nomi degli asset: [PrePackagedBinaryAssetName.php](https://github.com/php/pie/blob/main/src/Platform/PrePackagedBinaryAssetName.php), [WindowsExtensionAssetName.php](https://github.com/php/pie/blob/main/src/Platform/WindowsExtensionAssetName.php), [LibcFlavour.php](https://github.com/php/pie/blob/main/src/Platform/LibcFlavour.php), [Architecture.php](https://github.com/php/pie/blob/main/src/Platform/Architecture.php), [Package.php](https://github.com/php/pie/blob/main/src/DependencyResolver/Package.php)
- Release di PIE: <https://github.com/php/pie/releases> (1.4.0 per `pre-packaged-binary` e musl)
- php/pie-ext-binary-builder: <https://github.com/php/pie-ext-binary-builder>
- php/php-windows-builder: <https://github.com/php/php-windows-builder>
- RFC PIE/PECL: <https://wiki.php.net/rfc/adopt_pie_deprecate_pecl>; avviso su PECL: <https://pecl.php.net/>
- Versioni supportate di PHP: <https://www.php.net/supported-versions.php>
- Build ufficiali di PHP per Windows: <https://downloads.php.net/~windows/releases/>, <https://downloads.php.net/~windows/qa/>
- ext-php-rs: <https://github.com/extphprs/ext-php-rs>; PHPER: <https://github.com/phper-framework/phper>
- GitHub hosted runners: <https://docs.github.com/en/actions/reference/runners/github-hosted-runners>
- cargo-zigbuild (versione di glibc): <https://github.com/rust-cross/cargo-zigbuild#specify-glibc-version>
- Workflow di riferimento: [biscuit-php release.yml](https://github.com/ptondereau/biscuit-php/blob/main/.github/workflows/release.yml), [lindera release.yml](https://github.com/lindera/lindera/blob/main/.github/workflows/release.yml), [lindera config.m4](https://github.com/lindera/lindera/blob/main/lindera-php/config.m4), [flow-php job-arrow-extension.yml](https://github.com/flow-php/flow/blob/1.x/.github/workflows/job-arrow-extension.yml)

## Fatti sorprendenti

- Gli esempi alternativi tra parentesi in extension-maintainers.md (`php_yourext-4.1_php8.4-x86_64-glibc-nts.zip`, senza `-linux-`) **non corrispondono al codice**, che inserisce sempre il segmento `{os}`. Un asset con quei nomi non verrebbe mai trovato.
- Su macOS PIE riconosce `bsdlibc` solo se trova `otool`, che arriva con gli Xcode Command Line Tools. Senza `otool` cerca un asset `darwin-glibc`, non lo trova e ricade sulla build da sorgente.
- Il fallback `anylibc` per Linux è nel codice ma non nella documentazione.
- PIE verifica le attestazioni solo di sé stesso, non delle estensioni che installa.
- Un progetto dell'organizzazione ext-php-rs (grpc-php-rs) pubblica asset Windows che PIE non può trovare.
