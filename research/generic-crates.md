# Crate generiche per ZIP, deflate, XML e CFB in streaming

Ricerca per la issue #6. Data: 2026-11-17. Versioni esaminate: quelle correnti su crates.io in quella data.

Domanda: quali crate Rust generiche usare per i mattoni non specifici dei fogli di calcolo che servono al Core per la Streaming Read e la Streaming Write: ZIP (xlsx, ods), deflate, XML (lettura pull e scrittura) e il container CFB/OLE2 (xls). Per ognuna: licenza compatibile con `MIT OR Apache-2.0`, manutenzione, prestazioni, comportamento in memoria, target insoliti.

Metodo: metadati da crates.io (API `https://crates.io/api/v1/crates/<nome>`) e GitHub; lettura del sorgente pubblicato su crates.io delle crate generiche (consentito dall'ADR 0001). Nessun sorgente di librerie di fogli di calcolo è stato letto. Le affermazioni sul comportamento in memoria rimandano al file sorgente della versione indicata.

## Sintesi

| Categoria | Scelta | Alternativa |
|---|---|---|
| ZIP | [`zip`](https://crates.io/crates/zip) 9.x, senza feature di default | `rc-zip` (solo lettura, sans-io); `async_zip` solo se servisse async |
| Deflate | [`flate2`](https://crates.io/crates/flate2) con backend `miniz_oxide` (default) o `zlib-rs` | `miniz_oxide` diretto |
| XML lettura | [`quick-xml`](https://crates.io/crates/quick-xml) `Reader`/`NsReader` su `BufRead` | `xml` (ex `xml-rs`), più lenta |
| XML scrittura | `quick-xml::Writer` oppure `write!` + `quick_xml::escape` | `xmlwriter` (ferma dal 2019) |
| CFB lettura | [`cfb`](https://crates.io/crates/cfb) | nessuna alternativa seria |
| CFB scrittura | `cfb` se basta memoria **bassa ma proporzionale** al file; altrimenti un writer CFB proprio, specializzato | nessuna crate scrive a memoria costante |

**Detto esplicitamente, come chiede la issue: nessuna crate scrive CFB a memoria costante.** `cfb` è l'unica crate CFB mantenuta e scrive bene, ma tiene in RAM l'intera FAT (4 byte per settore) e la catena del flusso aperto, e richiede `Read + Write + Seek` sull'output. Vedi la sezione CFB.

## ZIP

### Candidate

| Crate | Versione | Licenza | Manutenzione | Lettura | Scrittura in streaming |
|---|---|---|---|---|---|
| [zip](https://crates.io/crates/zip) ([repo](https://github.com/zip-rs/zip2), [docs](https://docs.rs/zip)) | 9.6.1 (2026-11-16), MSRV 1.88 | MIT | Molto attiva (push 2026-11-17), ~107M download in 90 giorni | `ZipArchive` (`Read + Seek`) e `read_zipfile_from_stream` (solo `Read`) | Sì: `ZipWriter::new` (`Write + Seek`) e `ZipWriter::new_stream` (solo `Write`, data descriptor) |
| [rc-zip](https://crates.io/crates/rc-zip) ([repo](https://github.com/bearcove/rc-zip), [docs](https://docs.rs/rc-zip)) | 5.4.1 (2025-11-19) | Apache-2.0 OR MIT | Attiva, ultimo rilascio un anno fa | Sans-io (macchine a stati), adattatori sync/tokio in crate separate | **No**, sola lettura |
| [async_zip](https://crates.io/crates/async_zip) ([repo](https://github.com/Majored/rs-async-zip), [docs](https://docs.rs/async_zip)) | 0.0.19 (2026-08-22) | MIT | Attiva, ancora 0.0.x | Seek e stream | Sì, con data descriptor, ma solo API async (`futures`/`tokio`) |

### Comportamento in memoria di `zip`

- **Scrittura, output non seekable** (`ZipWriter::new_stream`, `src/write.rs` riga ~2172): avvolge l'output in `StreamWriter`, che conta i byte e rifiuta qualunque seek che non sia nullo. Con `seek_possible = false` ogni entry riceve il flag del data descriptor (`src/write.rs` ~820), quindi CRC e dimensioni arrivano dopo i dati: **dimensione dell'entry non nota in anticipo, supportata**. Memoria: lo stato del compressore più un record di metadati per entry (`files: IndexMap`), cioè O(numero di entry), non O(byte).
- **Scrittura, output seekable** (`ZipWriter::new`): niente data descriptor, l'header locale viene riscritto con seek alla chiusura dell'entry. Stessa memoria.
- **Zip64**: se un'entry supera 4 GiB e non si è impostato `large_file(true)` all'apertura, la scrittura fallisce e l'entry viene annullata (`src/write.rs` ~350). In streaming bisogna decidere prima, oppure usare `set_auto_large_file()` sul writer.
- **Una entry alla volta**: `ZipWriter` ha una sola entry aperta. Se il Core deve produrre due parti XML in parallelo, la seconda va scritta in un file temporaneo (eventualmente uno ZIP temporaneo, poi copiato già compresso con `raw_copy_file`, `src/write.rs` ~1396).
- **Lettura con `ZipArchive::new`** (`src/read/zip_archive.rs` ~432): legge e tiene in memoria la directory centrale, O(numero di entry). Ogni `ZipFile` è un `Read` che decomprime in streaming. Richiede `Seek`: serve perché le parti dentro l'archivio vanno lette in un ordine che non coincide con quello fisico.
- **Lettura solo `Read`** (`read_zipfile_from_stream`, `src/read/stream.rs` ~878): legge gli header locali in ordine fisico. Il README avverte che alcuni campi mancano. Utile solo se l'ordine fisico basta.
- **Feature**: il default attiva aes, bzip2, deflate64, lzma, ppmd, zstd, xz, zopfli (`Cargo.toml`, sezione `[features]`). Va usato `default-features = false` con `deflate-flate2` (backend `miniz_oxide`) o `deflate-flate2-zlib-rs`.

**Fatto sorprendente**: `zip` è passata dalla 2.0 alla 9.0 in circa due anni e mezzo (3.0 maggio 2025, 4.0 maggio 2025, 5.0 settembre 2025, 6.0 ottobre 2025, 7.0 dicembre 2025, 8.0 febbraio 2026, 9.0 ottobre 2026) e ha 17 versioni yanked su 153 (dati crates.io). La 2.0.0 stessa è yanked. Conviene fissare la major nel `Cargo.toml` e isolare l'uso di `zip` dietro un modulo del Core, così gli aggiornamenti toccano un solo punto.

### Raccomandazione ZIP

`zip` con `default-features = false`. È l'unica crate sync che scrive in streaming verso un `Write` non seekable con entry di dimensione ignota, ed è la più usata. `rc-zip` resta un'opzione di riserva per la sola lettura se `zip` desse problemi di API instabile. `async_zip` non serve: il Core e il Binding PHP sono sincroni.

## Deflate

| Crate | Versione | Licenza | Note |
|---|---|---|---|
| [flate2](https://crates.io/crates/flate2) ([repo](https://github.com/rust-lang/flate2-rs), [docs](https://docs.rs/flate2)) | 1.1.11 (2026-11-06), MSRV 1.67 | MIT OR Apache-2.0 | Organizzazione rust-lang. API `Read`/`Write` (`DeflateEncoder`, `DeflateDecoder`). Backend scelto per feature: `rust_backend` = `miniz_oxide` (default), `zlib-rs`, `zlib`, `zlib-ng` (C) |
| [miniz_oxide](https://crates.io/crates/miniz_oxide) ([repo](https://github.com/Frommi/miniz_oxide), [docs](https://docs.rs/miniz_oxide)) | 0.9.1 | MIT OR Zlib OR Apache-2.0 | Rust puro, `no_std` (`#![cfg_attr(not(feature = "std"), no_std)]` in `src/lib.rs`, con `alloc`) |
| [zlib-rs](https://crates.io/crates/zlib-rs) ([repo](https://github.com/trifectatechfoundation/zlib-rs)) | 0.6.8, MSRV 1.75 | Zlib | Rust puro, porting di zlib-ng; più veloce di `miniz_oxide` secondo il progetto. Licenza Zlib: permissiva, compatibile come dipendenza, ma aggiunge una licenza in più da dichiarare |
| [libdeflater](https://crates.io/crates/libdeflater) | 1.26.1 | Apache-2.0 | Binding C a libdeflate, **non** in streaming (solo buffer interi): escluso |

Memoria (sorgente `miniz_oxide` 0.9.1, `src/deflate/buffer.rs`): il compressore alloca buffer fissi, cioè dizionario 32 KiB, `next` e `hash` 64 KiB ciascuno, buffer LZ 64 KiB e buffer di uscita circa 83 KiB: circa 300 KiB **costanti** per ogni compressore. Il decompressore (`InflateState`, `src/inflate/stream.rs`) tiene una finestra di 32 KiB più tabelle: circa 40 KiB. Nessuno dei due cresce con i dati. Ne segue che conviene avere un solo compressore vivo per volta, cosa che `ZipWriter` fa già.

Target insoliti: i backend in Rust puro (`miniz_oxide`, `zlib-rs`) evitano un toolchain C per l'estensione PHP. Inoltre evitano un possibile conflitto di simboli con la zlib che PHP stesso linka: è un rischio plausibile, non verificato, ma è un motivo in più per non usare `libz-sys` statico.

**Raccomandazione**: non dipendere da `flate2` direttamente; passarci tramite `zip` con `deflate-flate2` (backend `miniz_oxide`). Se un benchmark sulla Streaming Write xlsx mostra che la compressione domina, provare `deflate-flate2-zlib-rs`: è un cambio di sola feature.

## XML

| Crate | Versione | Licenza | Modello | Prestazioni | Note |
|---|---|---|---|---|---|
| [quick-xml](https://crates.io/crates/quick-xml) ([repo](https://github.com/tafia/quick-xml), [docs](https://docs.rs/quick-xml)) | 0.42.0 (2026-08-22), MSRV 1.86 | MIT | Pull parser zero-copy, più `Writer` | Il README dichiara circa 50 volte più veloce di `xml-rs` sul file di benchmark dell'autore | ~181M download in 90 giorni. Ancora 0.x con una minor rompente ogni pochi mesi |
| [xml](https://crates.io/crates/xml) (ex [xml-rs](https://crates.io/crates/xml-rs), [repo](https://github.com/kornelski/xml-rs)) | 1.4.0 (2026-08-06) | MIT | Pull parser StAX con eventi posseduti (`String`) | Più lento, alloca per evento | Unico con limiti di sicurezza integrati (vedi sotto) |
| [xmlparser](https://crates.io/crates/xmlparser) | 0.13.6 (2023-09) | MIT/Apache-2.0 | Tokenizer su `&str` | Veloce | Richiede tutto il documento in memoria: escluso |
| [roxmltree](https://crates.io/crates/roxmltree) | 0.21.2 | MIT OR Apache-2.0 | DOM in sola lettura | | Albero intero in memoria: escluso per la Streaming Read |
| [xmlwriter](https://crates.io/crates/xmlwriter) | 0.1.0 (2019) | MIT | Solo scrittura | | Ferma dal 2019 |

Memoria di `quick-xml`: con `Reader::from_reader` su un `BufRead` e `read_event_into(&mut buf)`, il buffer contiene **un solo evento** alla volta e il chiamante lo svuota a ogni giro (esempio in `src/reader/buffered_reader.rs`). La memoria è quindi limitata dall'evento più grande (un tag con molti attributi o un nodo di testo lungo), non dalla dimensione del file. `NsReader` aggiunge uno stack dei namespace proporzionale alla profondità.

**Attenzione**: `quick-xml` non ha un limite configurabile sulla dimensione di un evento (`Config` in `src/reader/mod.rs` espone solo opzioni booleane). Un file ostile con un unico nodo di testo da 1 GiB fa crescere `buf` fino a 1 GiB. Il Core deve imporre il limite da sé, per esempio con un `BufRead` che conta i byte dall'ultimo evento oppure controllando `buf.len()`. `xml` invece ha `max_data_length`, `max_attribute_length`, `max_attributes`, `max_name_length` e limiti sull'espansione delle entità (`src/reader/config.rs`), ma con default molto alti (1 GiB per testo e attributo).

Encoding: xlsx e ods sono UTF-8 in pratica. La feature `encoding` di `quick-xml` (`encoding_rs`) serve solo per UTF-16 e si può lasciare spenta finché un corpus non la richiede.

Scrittura: `quick_xml::Writer` su qualunque `io::Write` (`src/writer.rs`, `write_event`, `create_element`) non bufferizza nulla oltre all'output. Per il caso più frequente (molte celle con struttura fissa) è altrettanto valido scrivere con `write!` dentro un `BufWriter` e usare `quick_xml::escape::escape` per i valori: meno astrazione, stessa memoria costante.

**Raccomandazione**: `quick-xml` per lettura e scrittura, con un limite sulla dimensione dell'evento imposto dal Core. `xml` resta il piano B se servissero i limiti integrati e le prestazioni non fossero critiche.

## CFB / OLE2

### Candidate

| Crate | Versione | Licenza | Stato |
|---|---|---|---|
| [cfb](https://crates.io/crates/cfb) ([repo](https://github.com/mdsteele/rust-cfb), [docs](https://docs.rs/cfb)) | 0.16.0 (2026-10-31), MSRV 1.74 | MIT | Attiva: 6 minor dal 2025, push 2026-11-12, ~34M download in 90 giorni, 4 issue aperte. Dipendenze: `fnv`, `uuid`, `web-time` |
| [ole](https://crates.io/crates/ole) | 0.1.15 (2018) | WTFPL | Sola lettura, abbandonata, licenza non accettabile: esclusa |
| `cfb-forensic` | | | Carving forense, ~80 download: non pertinente |

Le ricerche su crates.io per "cfb", "ole2", "compound file" e "structured storage" restituiscono come CFB generico solo `cfb`. Gli altri risultati sono librerie per documenti Office (Word, Visio, fogli di calcolo): l'ADR 0001 vieta di leggerle, e comunque non sono mattoni generici.

### Comportamento in memoria di `cfb` 0.16.0 (dal sorgente)

- **All'apertura** (`src/lib.rs` ~564-700) legge in memoria l'intera DIFAT, l'intera **FAT** come `Vec<u32>`, tutte le voci di directory e l'intera MiniFAT. La FAT ha una voce di 4 byte per settore: con settori da 512 byte (versione 3, quella usata normalmente dagli xls) sono **circa lo 0,8% della dimensione del file**; con settori da 4096 byte (versione 4) circa lo 0,1%.
- **`Allocator`** (`src/internal/alloc.rs`) tiene anche `free_sectors` e una `chain_cache: Option<(u32, Vec<u32>)>` con gli ID di settore della catena usata più di recente: altri 4 byte per settore del flusso aperto. Il commento spiega che la cache esiste perché senza di essa leggere o scrivere un flusso di n settori costava O(n²). In scrittura del flusso `Workbook` di un xls la cache arriva quindi a circa un altro 0,8% del file.
- **Buffer del flusso** (`src/internal/stream_buffer.rs`): parte da 1 KiB, cresce ×4 fino a `max_buffer_size`, default 1 MiB, configurabile con `OpenOptions::max_buffer_size`. Le scritture da 64 KiB in su (`DIRECT_IO_MIN`, `src/internal/stream.rs`) vanno dritte su disco.
- **Mini-stream**: un flusso sotto 4096 byte sta nel mini-stream. Quando cresce oltre, `cfb` lo migra in una catena normale copiando in un `Vec` temporaneo meno di 4096 byte (`src/internal/stream.rs` ~510). Quindi scrivere un flusso di dimensione non nota in anticipo funziona, senza picchi di memoria.
- **I/O**: `create_with` richiede `F: Read + Write + Seek` (`src/lib.rs` ~166), e le FAT e la directory vengono riscritte sul posto. Non si può scrivere verso un output non seekable (per esempio `php://output`): serve un file temporaneo o un buffer seekable.

Esempio numerico: un xls da 200 MB scritto con `cfb` in versione 3 tiene circa 1,6 MB di FAT più circa 1,6 MB di cache della catena più fino a 1 MiB di buffer. È **memoria bassa ma lineare** nella dimensione del file, non costante. BIFF8 limita ogni Sheet a 65.536 righe e 256 colonne, quindi la dimensione di un xls ha comunque un tetto pratico: il costo è contenuto, ma non soddisfa alla lettera la definizione di Streaming Write del glossario ("memoria che non cresce con la dimensione del file").

### Il CFB a memoria costante si può scrivere a mano

[MS-CFB](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/) è una specifica pubblica e il container è un mattone generico (ADR 0001), quindi un writer proprio è ammesso. Un xls ha pochi flussi (`Workbook`, opzionalmente `\x05SummaryInformation` e `\x05DocumentSummaryInformation`), e un writer specializzato può:

1. scrivere i settori del flusso `Workbook` in modo **contiguo**, così la sua catena FAT è aritmetica (settore i → i+1) e non va tenuta in memoria;
2. mettere i flussi piccoli nel mini-stream o, più semplicemente, gonfiarli a 4096 byte perché stiano nella FAT normale;
3. scrivere in coda i settori FAT, DIFAT e directory, generandoli al volo dal conteggio dei settori;
4. tornare con un seek all'header (512 byte) per scrivere gli offset definitivi.

La memoria resta O(1) (qualche settore di buffer). Resta però il seek finale sull'header: per un output non seekable bisogna comunque passare da un file temporaneo, oppure conoscere in anticipo la dimensione del flusso `Workbook`, cosa che in Streaming Write non è possibile. È un componente da circa qualche centinaio di righe, da validare con `cfb` come oracolo in lettura nei test.

### Raccomandazione CFB

- **Streaming Read xls**: `cfb`. Il costo dello 0,8% per la FAT è inevitabile in pratica, perché la FAT serve per seguire le catene in un file ad accesso casuale; la lettura del flusso `Workbook` avviene poi in streaming tramite `Stream: Read`.
- **Streaming Write xls**: decisione da prendere nella mappa. (a) Usare `cfb` subito e accettare memoria lineare ma piccola più un output seekable; (b) scrivere un writer CFB proprio, a memoria costante, per il caso "flussi contigui", tenendo `cfb` come oracolo nei test. Questa ricerca propende per (b) come obiettivo, con (a) come primo passo se serve arrivare presto a un xls funzionante.

## Target insoliti e `no_std`

Il Core gira come libreria dentro un'estensione PHP (cdylib su Linux, macOS, Windows). `no_std` non è un requisito. Tutte le scelte sopra sono in Rust puro con i backend indicati, quindi non serve un compilatore C. `cfb` dipende da `web-time` e `quick-xml` non ha dipendenze native, quindi anche un eventuale target wasm resterebbe possibile. `miniz_oxide` è l'unico componente `no_std` + `alloc`.

## Licenze

Tutte compatibili con `MIT OR Apache-2.0` come dipendenze: `zip` MIT, `flate2` MIT OR Apache-2.0, `miniz_oxide` MIT OR Zlib OR Apache-2.0, `quick-xml` MIT, `cfb` MIT. Se si sceglie il backend `zlib-rs`, la licenza Zlib va aggiunta all'elenco consentito (per esempio in `cargo-deny`). Escluse per licenza: `ole` (WTFPL).

## Domande aperte

- Excel accetta xls in CFB versione 4 (settori da 4096 byte)? Ridurrebbe di 8 volte la FAT di `cfb`. Da verificare con un file di prova, non con la specifica.
- Benchmark `miniz_oxide` contro `zlib-rs` sulla Streaming Write di un Workbook xlsx reale.
- Strategia per le parti XML che dovrebbero essere scritte in parallelo dentro lo stesso ZIP (file temporanei con `raw_copy_file` contro una diversa organizzazione del Core): è una questione dei File Format, fuori da questa issue.

## Fonti

- crates.io API: `https://crates.io/api/v1/crates/{zip,rc-zip,async_zip,flate2,miniz_oxide,zlib-rs,libdeflater,quick-xml,xml,xml-rs,xmlparser,roxmltree,xmlwriter,cfb,ole}` (versioni, licenze, date, download, yank), consultata il 2026-11-17.
- GitHub API `repos/<owner>/<repo>` per data dell'ultimo push e issue aperte: zip-rs/zip2, mdsteele/rust-cfb, tafia/quick-xml, rust-lang/flate2-rs, Frommi/miniz_oxide, trifectatechfoundation/zlib-rs, kornelski/xml-rs, Majored/rs-async-zip, bearcove/rc-zip.
- Sorgenti pubblicati su crates.io (`https://static.crates.io/crates/<nome>/<nome>-<versione>.crate`): zip 9.6.1 (`src/write.rs`, `src/read/stream.rs`, `src/read/zip_archive.rs`, `README.md`, `Cargo.toml`); cfb 0.16.0 (`src/lib.rs`, `src/internal/alloc.rs`, `src/internal/stream.rs`, `src/internal/stream_buffer.rs`); quick-xml 0.42.0 (`src/reader/`, `src/writer.rs`, `README.md`); xml 1.4.0 (`src/reader/config.rs`); flate2 1.1.11 (`Cargo.toml`); miniz_oxide 0.9.1 (`src/lib.rs`, `src/deflate/buffer.rs`, `src/inflate/stream.rs`); rc-zip 5.4.1 e async_zip 0.0.19 (`README.md`).
- Documentazione: [docs.rs/zip](https://docs.rs/zip), [docs.rs/cfb](https://docs.rs/cfb), [docs.rs/quick-xml](https://docs.rs/quick-xml), [docs.rs/flate2](https://docs.rs/flate2), [docs.rs/miniz_oxide](https://docs.rs/miniz_oxide).
- Specifiche: [MS-CFB](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/), [PKWARE APPNOTE.TXT](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT) (data descriptor, Zip64).
