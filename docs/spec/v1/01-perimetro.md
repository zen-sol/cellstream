## 1. Perimetro

cellstream legge e scrive fogli di calcolo in **Streaming Read** e **Streaming Write**, con memoria che non cresce con la dimensione del file. È un **Core** Rust indipendente (crate `cellstream`) più un **Binding** PHP come estensione nativa. Licenza `MIT OR Apache-2.0`, open source e senza scopo di lucro.

### Cosa fa la v1

| File Format | Lettura | Scrittura |
|---|---|---|
| csv (RFC 4180 e dialetto di Excel) | sì | sì |
| xlsx (OOXML Transitional) | sì, anche xlsm (le macro si ignorano) | sì (solo xlsx, mai xlsm) |
| xls (BIFF8 in CFB versione 3) | sì | **sì**: è il differenziatore |
| ods (ODF 1.2–1.4) | sì | sì (ODF 1.4) |

In ogni File Format, dove il formato lo permette:

- Value (§5.1), Formule in Canonical Formula Syntax con il Cached Result (§5.2);
- Style del nucleo comune e Number Format (§5.3);
- celle unite (§5.5) e larghezza delle colonne (§5.4);
- Document Properties standard (§5.6);
- più Sheet per Workbook, in lettura in qualsiasi ordine, uno alla volta.

### Piattaforme

- **PHP** 8.3, 8.4 e 8.5, NTS e ZTS.
- **Sistemi**: Linux x86_64 e aarch64 (glibc e musl), macOS arm64, Windows x64. Linux è la priorità.
- **Matrice di build**: 6 piattaforme × NTS/ZTS × 3 versioni di PHP = **36 build** ([Distribuzione di un'estensione PHP precompilata](https://github.com/zen-sol/cellstream/issues/5)).

### Fuori dalla v1

L'elenco completo, con il motivo, è nella sezione Out of scope della mappa, e ogni voce ha un'[issue `futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo). In breve: Editing, grafici e immagini, tabelle pivot, macro, motore di calcolo, file cifrati (riconosciuti e rifiutati nella v1), xlsb, fods, xlsx Strict, Rich Text, Style oltre il nucleo, proprietà personalizzate, binding per altri linguaggi. La Fase 11 (§15) ne porta alcune nelle versioni 0.x: xlsx Strict in lettura, rientro e bordi diagonali, proprietà personalizzate, poi file cifrati (§9.5) e Rich Text. La Fase 12 porta l'Editing (§9.6, [#29](https://github.com/zen-sol/cellstream/issues/29)).
