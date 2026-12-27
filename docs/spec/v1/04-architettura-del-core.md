## 4. Architettura del Core

### 4.1 Crate e moduli

([Organizzazione del repo e delle crate](https://github.com/zen-sol/cellstream/issues/25))

- **`cellstream`**: l'unica crate pubblicata. Un modulo per File Format (`csv`, `xlsx`, `xls`, `ods`), più i moduli condivisi (modello, errori, Formule, Memory Budget, file temporanei, lettore e writer CFB privati). Nessuna feature Cargo per File Format nella v1.
- **`cellstream-php`**: il Binding, `cdylib`, `publish = false`.
- **`xtask`**: script di servizio in Rust (fetch del corpus, controllo degli stub, differenziale con LibreOffice, fixture di LibreOffice), `publish = false`.

### 4.2 Due livelli per File Format

([ADR 0003](../../adr/0003-raw-layer-under-the-model.md))

- **Livello grezzo**: legge e scrive le unità native (eventi XML per parte in xlsx e ods, record BIFF in xls), comprese quelle che il modello non conosce, più il testo nativo delle Formule.
- **Livello del modello**: Value, Style e Formula in Canonical Formula Syntax, costruiti sopra il livello grezzo, in lettura e in scrittura.
- **xls** ha in più un livello di byte fra lo stream CFB e il parser dei record: `Decrypted` (`xls/decrypt.rs`), che decifra i dati dei record di un file con password (§9.5) e lascia passare gli altri.
- Il livello grezzo è interno: nessuna API pubblica nella v1.

### 4.3 Tipi per File Format e facciata

([Forma dell'API Rust del Core](https://github.com/zen-sol/cellstream/issues/11))

- Tipi concreti pubblici per File Format (`xlsx::Reader`, `xls::Writer`, ...), che implementano trait interni **sigillati**. Nessun trait pubblico nella v1.
- La facciata è `enum Reader` / `enum Writer`, `#[non_exhaustive]`.
- Il modello (Value, Style, `StyleId`, Formula, tipi di riga) è condiviso fra lettura e scrittura.
- API solo sincrona. Reader e Writer sono `Send` ma non `Sync`.
- Il Core non legge nessuna configurazione globale e non chiama mai la Zend API.

### 4.4 AST delle Formule

([ADR 0004](../../adr/0004-format-neutral-formula-ast.md), [Sintassi delle Formule tra File Format](https://github.com/zen-sol/cellstream/issues/15))

Un unico AST interno, neutro rispetto al formato. Sopra ci sono:

- il **parser della Canonical Formula Syntax**, l'unico parser di scrittura per tutti i formati;
- il parser di OpenFormula (lettura ods) e l'emettitore OpenFormula (scrittura ods);
- l'emettitore del testo xlsx (con i prefissi `_xlfn.`/`_xlws.`) e il parser del testo xlsx;
- il **decompilatore** Ptg → AST (lettura xls) e il **compilatore** AST → Ptg (scrittura xls).

L'AST resta interno.

### 4.5 Contabilità del Memory Budget, file temporanei, output

Vedi §10.

### 4.6 Dipendenze

| Ruolo | Crate | Vincoli |
|---|---|---|
| ZIP | nessuna | Lettura nostra (`zip_source.rs`, [#588](https://github.com/zen-sol/cellstream/issues/588) D1, decisione dell'utente): la crate `zip` allocava la central directory dal conteggio dichiarato, fuori budget (§10.1); resta come oracolo dei test, dev-dependency con `default-features = false` e la feature `deflate-flate2`. La scrittura è nostra (`zip_archive.rs`, APPNOTE 6.3.10), perché la crate non sa scrivere una entry da byte deflate già pronti (§9.3) ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R6, decisione dell'utente, [#42](https://github.com/zen-sol/cellstream/issues/42)): una entry alla volta, data descriptor con firma, entry Zip64 solo per il `content.xml` di un ods oltre 4 GiB (§9.1, §9.3), timestamp 1980-01-01 00:00 |
| CRC-32 delle entry scritte | `crc32fast` | già dipendenza di `flate2` |
| Deflate | `flate2` con `default-features = false` e la feature `zlib-rs`, dipendenza diretta | Rust puro; rispetto a `miniz_oxide` scrive xlsx e ods circa il 46% più in fretta nel Core, con file da −0,1% a +2,2%, misurati al livello 6; il livello di xlsx e ods è 5 se `WriteOptions::compression` non ne dà un altro (§6) ([#135](https://github.com/zen-sol/cellstream/issues/135), [#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R7, decisione dell'utente). Una parte oltre i 64 KiB si comprime su un thread suo (`deflate.rs`, decisione dell'utente, Fase 11, 11.5f, [#563](https://github.com/zen-sol/cellstream/issues/563)): chi chiama genera l'XML e scrive il sink, che quindi non deve essere `Send`, e un errore di I/O esce a una delle scritture seguenti o a `finish()`; allo stesso modo un panic di quel thread si rilancia in chi chiama e un errore del compressore torna col suo testo, come senza thread ([#827](https://github.com/zen-sol/cellstream/issues/827) 11.11 R13, decisione dell'utente); da PHP xlsx M si scrive in circa il 20% di tempo in meno. Se il thread non si può creare comprime chi chiama, con gli stessi byte nel file; il `Drop` senza `finish()` aspetta che il thread finisca, perché PHP può scaricare subito dopo il codice che esegue; nessuna opzione nell'API |
| XML | `quick-xml` | pull parser e writer; i limiti di dimensione li impone il Core (§10.1); feature `encoding` per leggere le parti UTF-16, che porta `encoding_rs` |
| Oracolo CFB nei test | `cfb` | dev-dependency: lettura e scrittura del Core sono nostre (§9.2) ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.11 R5, decisioni dell'utente, [#303](https://github.com/zen-sol/cellstream/issues/303)) |
| File temporanei | `tempfile` | major fissata; file anonimi per i temporanei (§10.3); file con nome solo per il fratello dell'output (§10.4) |
| Encoding csv e code page di xls | `encoding_rs` | etichette WHATWG; UTF-32 lo implementiamo noi. Dipendenza diretta dalla [Fase 4, 4.30](https://github.com/zen-sol/cellstream/issues/178): le code page legacy di `SummaryInformation` (§5.6), decodificate senza sostituzioni, così un byte non valido dà un campo illeggibile |
| Cifratura (§9.5) e file temporanei cifrati (§10.3) | `aes`, `cbc`, `cfb-mode`, `ctr`, `blowfish`, `rc4`, `md-5`, `sha1`, `sha2`, `hmac`, `pbkdf2`, `argon2`, `ghash`, `subtle`, `getrandom`; `aes-gcm` solo nei test, come oracolo | crate di RustCrypto, più `subtle` (confronti a tempo costante) e `getrandom` (sale e chiavi casuali): mai algoritmi scritti qui (decisione dell'utente, [Fase 11, 11.8](https://github.com/zen-sol/cellstream/issues/827)); Rust puro, senza le feature di default che non servono |
| Binding | `ext-php-rs` 0.16.x | **versione bloccata**, esclusa da Dependabot |
| Test | `insta`, `proptest`, `stats_alloc`, `criterion` | dev-dependency |

Nessuna dipendenza C. Nessuna dipendenza per le date (`chrono`, `time`): i tipi data sono nostri (§5.1). Fonti: [Crate generiche per ZIP, deflate, XML e CFB in streaming](https://github.com/zen-sol/cellstream/issues/6), [Toolchain Rust per estensioni PHP 8.3+](https://github.com/zen-sol/cellstream/issues/4), [File temporanei del Core: compressione, posizione e pulizia](https://github.com/zen-sol/cellstream/issues/26). Ogni nuova dipendenza passa da `cargo-deny`.
