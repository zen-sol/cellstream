# Toolchain Rust per estensioni PHP 8.3+

Ricerca per la issue #4. Stato delle fonti al 17 novembre 2026. Il vocabolario segue `GLOSSARY.md` (Core, Binding, Cell, Streaming Read, Streaming Write).

## Domanda

Qual è la toolchain migliore per scrivere in Rust il Binding PHP del Core? Criteri: PHP 8.3, 8.4 e 8.5; NTS e ZTS; Linux (glibc e musl, x86_64 e aarch64), macOS arm64, Windows x64; maturità; licenza; iteratori, eccezioni, classi e stub per gli IDE; overhead per riga o per Cell. Inoltre: le allocazioni del Core sono visibili a `memory_get_usage()` e soggette a `memory_limit`?

## In breve

- **Raccomandazione: ext-php-rs** (0.16.x), con versione bloccata nel `Cargo.lock`, più un piccolo allocatore contatore nostro. È l'unica toolchain Rust che copre tutta la matrice richiesta e ha la licenza compatibile (MIT OR Apache-2.0, la stessa di cellstream).
- **Costo principale**: su Windows serve **Rust nightly**, perché l'ABI `vectorcall` non è ancora stabile in Rust.
- **Piano B**: uno shim C scritto a mano sopra un'ABI C del Core. Evita nightly e dà accesso a tutta la Zend API, ma raddoppia i sistemi di build e sposta il codice `unsafe` in C.
- **Memoria**: oggi la memoria allocata dal Core **non** si vede in `memory_get_usage()` e non conta per `memory_limit`, perché passa dall'allocatore di sistema e non dallo Zend MM. Un `#[global_allocator]` su `emalloc` non è praticabile. La strada percorribile è un allocatore *con scope* su Zend MM (`allocator_api`, stabile da Rust 1.100) per i buffer grandi, più un contatore esposto in PHP.

## Opzioni considerate

1. **ext-php-rs**: binding Rust della Zend API generati con bindgen, più macro (`#[php_function]`, `#[php_class]`, `#[php_impl]`, `#[php_module]`) e il tool `cargo-php`.
2. **phper**: framework Rust alternativo per estensioni PHP.
3. **Shim C sopra un'ABI C del Core**: il Core esporta funzioni `extern "C"` (header generato con cbindgen) e una classica estensione C (`config.m4` / `config.w32`, compilata con `phpize` o con il PHP SDK su Windows) le chiama.
4. **ext/ffi di PHP**: il Core compilato come `cdylib` e caricato a runtime con `FFI::cdef()`. Nessuna estensione nativa.

## Tabella di confronto

| Criterio | ext-php-rs | phper | Shim C su ABI C del Core | ext/ffi |
|---|---|---|---|---|
| Licenza | MIT OR Apache-2.0 [1] | MulanPSL-2.0 [10] | nostra | n/a (ext/ffi fa parte di PHP) |
| PHP 8.3 / 8.4 / 8.5 | sì, CI su 8.1–8.6 [2] | sì, 7.0–8.5 [10] | sì | sì |
| NTS e ZTS | sì, entrambi in CI su Linux, macOS e Windows [2] | sì [10] | sì | sì |
| Linux glibc | sì (CI ubuntu-latest) [2] | sì | sì | sì |
| Linux musl | sì, CI Alpine NTS+ZTS 8.1–8.6 [2][3] | non documentato | sì | sì |
| Linux aarch64 | compila, ma **non c'è nella CI** [2] | non documentato | sì | sì |
| macOS arm64 | sì (macos-latest) [2] | sì [10] | sì | sì |
| Windows x64 | sì, ma **solo Rust nightly** e solo PHP di windows.php.net [3] | **no** [10] | sì, Rust stable | sì |
| Maturità | 0.x, rilasci frequenti (0.16.5 del 17/11/2026), ~850 stelle, 17 issue aperte [1][4] | 0.x, ~360 stelle | dipende da noi | stabile, ma con limiti di deploy |
| Classi | `#[php_class]` + `#[php_impl]` [5] | sì | a mano in C | no (solo struct C) |
| Iteratori PHP | la classe Rust implementa `\Iterator` / `\IteratorAggregate` [5]; si possono anche consumare generatori PHP (`ZendIterator`) [6] | sì | `get_iterator` personalizzato, il più efficiente | no |
| Generatori (`yield`) scritti in Rust | no: si espone una classe `Iterator` | no | no | no |
| Eccezioni | `PhpResult<T>` / `PhpException`, anche classi di eccezione proprie [7] | sì | a mano | no |
| Stub per gli IDE | `cargo php stubs`, generati dai doc comment Rust; **non funziona su Windows** [3][8] | parziale | a mano (`*.stub.php` + `gen_stub.php` di php-src) | n/a |
| Overhead per chiamata | ~343 istruzioni per chiamata dopo il fast path [9] | simile | il minimo possibile | alto, e niente classi |
| Distribuzione PIE | binari precompilati (`pre-packaged-binary`) [11] | idem | anche build da sorgente con `phpize` [11] | via Composer, ma richiede `ffi.enable` [12] |

## Dettagli per criterio

### Versioni di PHP, NTS/ZTS e piattaforme (ext-php-rs)

La matrice CI di `build.yml` [2] compila e testa ext-php-rs su `ubuntu-latest`, `macos-latest` e `windows-latest` con PHP 8.1–8.6, `ts` e `nts`. Su Windows esclude Rust stable ("ext-php-rs requires nightly Rust when on Windows") ed esclude PHP 8.6, perché windows.php.net non pubblica ancora il devel pack della nightly. Un job separato, `build-musl`, compila e testa su Alpine con PHP 8.1–8.6-rc, NTS e ZTS. Ci sono anche job con FrankenPHP (ZTS, riavvio dei worker), con ASan e con l'SAPI embed.

Limiti documentati nel README [3]:

- **Windows**: serve Rust nightly per la feature `abi_vectorcall`, perché alcune funzioni di PHP su Windows usano la convenzione di chiamata `vectorcall`. Il tracking issue di Rust (#124485) è ancora aperto [13]. Ogni crate del Binding deve avere `#![cfg_attr(windows, feature(abi_vectorcall))]`. Funziona solo con i PHP di windows.php.net: il build script scarica il devel pack da windows.php.net **durante la build** [14], quindi la CI Windows ha bisogno di rete o di una cache.
- **musl**: serve `-C target-feature=-crt-static` e libclang (la feature `runtime`, attiva di default, oppure `_static`).
- **Toolchain**: serve libclang (bindgen) su tutte le piattaforme e `cl.exe` su Windows.
- **aarch64 Linux** non compare nella CI di ext-php-rs: dovremo coprirlo con la nostra CI.

### Maturità e manutenzione

Il repository si è spostato da `davidcole1340/ext-php-rs` a `extphprs/ext-php-rs`. Ha rilasci con release-plz quasi ogni due settimane (0.16.4 il 1/11/2026, 0.16.5 il 17/11/2026) [4]. È ancora in 0.x: c'è già una guida di migrazione verso v0.17 [15], quindi aspettiamoci rotture a ogni minor e blocchiamo la versione. Tre maintainer elencati in `Cargo.toml` [1]. Tra le issue aperte rilevanti per noi [4]:

- #854 "Scoped Zend MM allocator (ZendAlloc)", proposta del 17/11/2026, vedi sotto;
- #199 nessun supporto per union/intersection/DNF type nei type hint;
- #800 non compila con `zend_long` a 32 bit (non ci riguarda, i nostri target sono a 64 bit).

phper ha licenza MulanPSL-2.0 e non supporta Windows [10]: è escluso da due criteri vincolanti.

### Iteratori, classi, eccezioni, stub

- **Classi**: `#[php_class]` su una struct Rust, metodi con `#[php_impl]`, interfacce built-in con `#[php(implements(ce = ce::iterator, stub = "\\Iterator"))]` [5]. La guida mostra un `RangeIterator` completo che implementa `current/key/next/rewind/valid` e si usa con `foreach`. Per la Streaming Read basta una classe `Reader` che implementa `\Iterator` (o `\IteratorAggregate` che restituisce un iteratore di righe).
- **Generatori**: non si può scrivere un generatore PHP in Rust. Si espone una classe `Iterator`: dal punto di vista dell'utente PHP il risultato è lo stesso (`foreach`, `iterator_to_array`, `yield from`). In senso inverso, Rust può consumare un generatore PHP passato come argomento (`&mut ZendIterator`) [6]. Questo serve per la Streaming Write, che può accettare un `iterable` di righe.
- **`get_iterator` personalizzato**: ext-php-rs espone `ClassEntry::get_iterator` solo per *consumare* un iteratore. Le macro non permettono di installare un handler `get_iterator` proprio, che eviterebbe la chiamata dei metodi a ogni passo. Si può fare via FFI grezza sul `zend_class_entry`, ma è `unsafe` e fuori dalle macro.
- **Eccezioni**: una funzione che restituisce `PhpResult<T>` lancia un'eccezione PHP se il risultato è `Err`. Si possono usare classi di eccezione proprie e convertire da `anyhow` [7].
- **Bailout**: un errore fatale fa `longjmp` e salta i frame Rust senza eseguirne i distruttori (Linux e macOS; su Windows MSVC li esegue, ma non bisogna contarci). `BailoutGuard` mitiga il problema [16]. Per il Core è rilevante quando chiamiamo callback PHP dentro codice Rust.
- **Stub**: `cargo php stubs` genera un file `.php` di stub dai doc comment Rust, per PhpStorm e Intelephense [8]. Non funziona su Windows [3]: si generano in CI su Linux e si versionano.

### Overhead per riga o per Cell

Dati del maintainer, misurati con callgrind (PHP 8.4 NTS) nella issue #310 [9]:

- una chiamata a una `#[php_function]` costa **~343 istruzioni** dopo il "zero-alloc fast path" (PR #699, merge del 27/03/2026), contro ~1.000–1.460 di prima;
- la lettura e la scrittura delle proprietà sono 1,5–4 volte più veloci dopo la PR #720 (merge del 14/04/2026).

Con un `foreach` su una classe che implementa `\Iterator`, il motore chiama `valid`, `current`, `key` e `next` a ogni riga: sono circa 4 chiamate, cioè nell'ordine di 1.500–2.000 istruzioni per riga, a cui si somma la costruzione dell'array di Cell. È trascurabile rispetto al parsing XML di una riga xlsx o ods. Il costo che conta è quello **per Cell**: conviene che `current()` restituisca un array PHP già costruito con tutte le Cell della riga, e non oggetti `Cell` uno per uno. Lo stesso vale per la Streaming Write: una chiamata `writeRow(array)` per riga, mai una chiamata per Cell.

### Memoria: `memory_get_usage()` e `memory_limit`

**Risposta breve: no.** `memory_get_usage()` restituisce `zend_memory_usage()` e `memory_limit` è controllato in `zend_mm_check_limit()`. Entrambi contano solo i blocchi del gestore di memoria Zend (Zend MM: `emalloc`/`efree`) [17]. L'allocatore globale di Rust usa `malloc` di sistema, quindi tutto ciò che il Core alloca (buffer di decompressione, tabella delle shared string, buffer di riga) è invisibile a PHP. ext-php-rs offre solo `ext_php_rs::alloc::emalloc/efree` grezzi [18].

**Opzioni per renderle visibili:**

1. **`#[global_allocator]` che passa per `emalloc`: scartata.** Zend MM libera tutta la sua memoria alla fine della module startup e di ogni richiesta, quindi strutture `static` o allocate in MINIT verrebbero liberate sotto i nostri piedi. Inoltre lo heap è per thread in ZTS, e ogni thread non PHP non ha uno heap [19]. ext-php-rs stessa costruisce le tabelle di classi e funzioni sullo heap in MINIT [20].
2. **Allocatore con scope su Zend MM, solo per i buffer grandi: raccomandata, da costruire.** Rust 1.100 (12/11/2026) ha stabilizzato la parte centrale di `allocator_api` (`Vec::new_in`, `Box::new_in`) [21]. La issue ext-php-rs #854 [19] propone `ext_php_rs::alloc::scope(|alloc| { Vec::new_in(alloc) ... })`: il lifetime impedisce al buffer di sopravvivere alla richiesta, e il tipo `!Send` lo lega al thread. La proposta è aperta e non c'è ancora un'implementazione. Noi possiamo applicare lo stesso schema nel Binding, solo per le poche strutture che crescono (buffer di riga, tabella delle shared string), passando l'allocatore al Core come parametro generico. Il Core resta indipendente da PHP perché accetta qualunque `A: Allocator`.
3. **Contatore nostro + funzione PHP dedicata: raccomandata, subito.** Un `#[global_allocator]` che avvolge `System` e aggiorna contatori atomici costa pochi nanosecondi per allocazione. Con quei contatori il Binding espone una funzione `cellstream_memory_usage()` (o un metodo statico). È visibile anche ai profiler applicativi, ma non conta per `memory_limit`.
4. **Budget esplicito nel Core**: il Core accetta un limite di memoria (per esempio letto da `memory_limit` all'apertura del Workbook) e fallisce con un errore pulito se una struttura lo supera. È complementare alla 2 e alla 3.

**Novità importante su `memory_limit` (ottobre 2026).** Il commit php-src "Avoid state corruption via bailout" (CVE-2026-109618 e CVE-2026-109619) [22] cambia il comportamento quando si supera `memory_limit`. L'allocazione non fa più un `longjmp` immediato. L'errore viene accodato (`EG(delayed_oom)`) e sollevato dopo, quando il controllo torna alla VM, come `UnwindExit` [17]. Il commit aggiunge anche le allocazioni *fallibili* `_femalloc`/`_ferealloc`/`_safe_femalloc`, che oltre il limite restituiscono `NULL`. È incluso in **PHP 8.3.36, 8.4.27 e 8.5.12** (verificato sui tag: l'header `zend_alloc.h` di `php-8.4.26` non contiene `femalloc`, quello di `php-8.4.27` sì) [23]. Conseguenze:

- con queste patch release, un allocatore Rust su Zend MM può restituire `Err` invece di saltare i frame Rust: l'opzione 2 diventa sicura;
- `_femalloc` dipende dalla **patch** release, non dalla API version: un `.so` compilato contro 8.4.27 deve caricarsi anche su 8.4.26. Va risolto a runtime (`dlsym` / `GetProcAddress`), e quando manca serve un fallback, come propone #854 [19];
- il "hard limit" (`memory_hard_limit_percent`, disattivato di default) termina il processo con `_exit(137)` [17];
- la guida di ext-php-rs su `BailoutGuard` dice ancora che `memory_limit` causa un bailout [16]: è vero solo prima di queste patch.

## Raccomandazione

**Usare ext-php-rs** per il Binding PHP, con queste condizioni:

1. **Versione bloccata** (`ext-php-rs = "=0.16.5"` o con `Cargo.lock`) e aggiornamenti voluti, perché in 0.x ogni minor rompe qualcosa [15].
2. **Rust stable ovunque tranne Windows**, dove si usa una **nightly fissata** in `rust-toolchain.toml` del solo crate del Binding. Il Core resta su stable e non dipende da PHP. Va rivalutato quando `abi_vectorcall` verrà stabilizzato [13].
3. **CI nostra** per ciò che ext-php-rs non testa: Linux aarch64 (glibc e musl) e Windows ZTS/NTS su PHP 8.3–8.5. Distribuzione come binari precompilati PIE (`pre-packaged-binary`) [11].
4. **API PHP a grana di riga**: `Reader` implementa `\Iterator` (o `\IteratorAggregate`) e restituisce un array per riga. `Writer::writeRow(array)` / `writeRows(iterable)` accetta anche generatori PHP. Errori come classi di eccezione `Cellstream\…` tramite `PhpResult`.
5. **Memoria**: subito il contatore (opzione 3) e un budget nel Core (opzione 4). Poi l'allocatore con scope su Zend MM (opzione 2) per i buffer grandi, con `_femalloc` risolto a runtime su 8.3.36+/8.4.27+/8.5.12+. Possiamo contribuirlo a ext-php-rs tramite #854 invece di mantenerlo da soli.

**Perché non le alternative:**

- **phper** è escluso: licenza MulanPSL-2.0 e niente Windows [10].
- **ext/ffi** è escluso: `ffi.enable` vale `preload` di default, quindi fuori dalla CLI serve il preloading o una modifica alla configurazione [12]. Inoltre non offre classi né iteratori nativi e ha un overhead per chiamata alto.
- **Shim C** resta il piano B. Conviene se nightly su Windows diventa un problema bloccante, o se serve un handler `get_iterator` personalizzato per spremere l'overhead per riga. Il prezzo è doppio: due sistemi di build (`config.m4` e `config.w32`) che devono linkare una staticlib Rust, e glue C scritto a mano senza le garanzie delle macro. Il Core va comunque progettato in modo che un'ABI C sia possibile, così il cambio resta solo nel Binding.

## Domande aperte

- Misurare davvero il costo per riga di un `foreach` su `\Iterator` implementato in Rust, contro un array restituito in blocco, con un prototipo di un solo Sheet.
- Verificare che la nightly fissata produca DLL caricabili da tutte le build ZTS/NTS di windows.php.net per 8.3–8.5 (VS16/VS17) [14].
- Decidere se il Binding deve costruire l'array di riga con stringhe interne PHP (zero copie) o copiare da Rust.

## Fonti

1. ext-php-rs, `Cargo.toml` (licenza, versione 0.16.5, autori): https://github.com/extphprs/ext-php-rs/blob/main/Cargo.toml
2. ext-php-rs, workflow CI `build.yml` (matrice OS/PHP/TS, musl, embed, FrankenPHP, ASan): https://github.com/extphprs/ext-php-rs/blob/main/.github/workflows/build.yml
3. ext-php-rs, `README.md` (requisiti, Windows nightly/vectorcall, musl, stub non su Windows): https://github.com/extphprs/ext-php-rs/blob/main/README.md
4. ext-php-rs, release e issue: https://github.com/extphprs/ext-php-rs/releases e https://github.com/extphprs/ext-php-rs/issues
5. Guida ext-php-rs, Classes (implements, "Implementing Iterator"): https://github.com/extphprs/ext-php-rs/blob/main/guide/src/macros/classes.md
6. Guida ext-php-rs, `ZendIterator`: https://github.com/extphprs/ext-php-rs/blob/main/guide/src/types/iterator.md
7. Guida ext-php-rs, Exceptions: https://github.com/extphprs/ext-php-rs/blob/main/guide/src/exceptions.md
8. Guida ext-php-rs, cargo-php e stub: https://github.com/extphprs/ext-php-rs/blob/main/guide/src/getting-started/cargo-php.md
9. ext-php-rs issue #310 "Slower Than C" (misure callgrind dei maintainer), PR #699 e #720: https://github.com/extphprs/ext-php-rs/issues/310 , https://github.com/extphprs/ext-php-rs/pull/699 , https://github.com/extphprs/ext-php-rs/pull/720
10. phper, README (matrice di supporto, licenza MulanPSL-2.0): https://github.com/phper-framework/phper
11. PIE, documentazione per i maintainer di estensioni (`pre-packaged-binary`, nomi degli artefatti per OS/libc/TS): https://github.com/php/pie/blob/main/docs/extension-maintainers.md
12. Manuale PHP, configurazione FFI (`ffi.enable`): https://www.php.net/manual/en/ffi.configuration.php
13. Rust, tracking issue per l'ABI `vectorcall` (#124485, aperta): https://github.com/rust-lang/rust/issues/124485
14. ext-php-rs, `windows_build.rs` (download del devel pack, VS16/VS17/VS18): https://github.com/extphprs/ext-php-rs/blob/main/windows_build.rs
15. ext-php-rs, guide di migrazione (v0.14, v0.16, v0.17): https://github.com/extphprs/ext-php-rs/tree/main/guide/src/migration-guides
16. Guida ext-php-rs, Bailout Guard: https://github.com/extphprs/ext-php-rs/blob/main/guide/src/advanced/bailout_guard.md
17. php-src, `Zend/zend_alloc.c` (ramo PHP-8.3: `zend_mm_check_limit`, `zend_mm_delayed_error`, `zend_handle_delayed_oom`, `_femalloc`, hard limit): https://github.com/php/php-src/blob/PHP-8.3/Zend/zend_alloc.c e `zend_alloc.h`: https://github.com/php/php-src/blob/PHP-8.3/Zend/zend_alloc.h
18. ext-php-rs, `src/alloc.rs`: https://github.com/extphprs/ext-php-rs/blob/main/src/alloc.rs
19. ext-php-rs issue #854 "Scoped Zend MM allocator (ZendAlloc)": https://github.com/extphprs/ext-php-rs/issues/854
20. Guida ext-php-rs, Memory Model at MINIT: https://github.com/extphprs/ext-php-rs/blob/main/guide/src/advanced/minit_memory.md
21. Rust 1.100.0 release notes (stabilizzazione di `allocator_api`): https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/
22. php-src, commit "Avoid state corruption via bailout": https://github.com/php/php-src/commit/3584a98bda0f2c0d367255b046798b0d3a221a19 (ramo 8.2: https://github.com/php/php-src/commit/01a40e89fbfc499936e3b05888d8f00bfde886df)
23. php-src, `zend_alloc.h` ai tag `php-8.4.26` e `php-8.4.27`: https://github.com/php/php-src/blob/php-8.4.26/Zend/zend_alloc.h , https://github.com/php/php-src/blob/php-8.4.27/Zend/zend_alloc.h
