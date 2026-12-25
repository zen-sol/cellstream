<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cellstream-logo-dark.svg">
    <img src="assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[English](README.md)

Lettura e scrittura in streaming di fogli di calcolo **csv, xls, xlsx e ods**, con memoria bassa che non cresce con la dimensione del file. Un Core in Rust e un'estensione PHP nativa.

## Perché cellstream

- **Streaming in entrambe le direzioni**: le righe si leggono e si scrivono una alla volta. Nessuna struttura cresce con il numero di righe: ciò che può crescere con il file è contato in un Memory Budget, e le stringhe condivise, quando lo raggiungono, si riversano in file temporanei anonimi.
- **Quattro formati, in lettura e in scrittura**, dietro un'unica API:

  | Formato | Lettura | Scrittura |
  |---|---|---|
  | csv (RFC 4180 e dialetto di Excel) | sì | sì |
  | xlsx (OOXML Transitional) | sì, anche xlsm (le macro si ignorano) | sì |
  | xls (BIFF8) | sì | **sì** |
  | ods (ODF 1.2–1.4) | sì | sì (ODF 1.4) |

- **Scrittura di xls** in streaming, per i sistemi che chiedono ancora il vecchio formato.
- **Non solo valori**: Formule con il risultato in cache, tradotte fra i dialetti di Excel e di OpenFormula; il nucleo comune degli Style e dei Number Format; celle unite; larghezza delle colonne; proprietà standard del documento; più Sheet per Workbook.
- **Robusto sui file ostili**: nessun conteggio dichiarato dal file è affidabile, un input malformato dà un errore e mai un panic, e la crate vieta il codice `unsafe`.
- **Clean-room**: scritto solo dalle specifiche pubbliche (ECMA-376, ODF 1.4, [MS-XLS] e i documenti Microsoft collegati) e verificato su file salvati da Excel desktop e da LibreOffice.

## Prestazioni

Misurate da PHP 8.3, attraverso il Binding, su dati misti (interi, decimali, stringhe, Bool e date) in 20 colonne. Ogni misura ha un processo suo, e una lettura tocca ogni Value.

**Tempo**, in secondi: la mediana di 5 ripetizioni su 100.000 righe (65.536 per xls).

| | cellstream | Confronto | |
|---|---:|---|---:|
| xlsx, lettura | **2,62** | OpenSpout 12,31 | 4,7× più veloce |
| xlsx, scrittura | **2,54** | OpenSpout 11,22 | 4,4× più veloce |
| ods, lettura | **4,96** | OpenSpout 6,09 | 1,2× più veloce |
| ods, scrittura | **2,20** | OpenSpout 11,62 | 5,3× più veloce |
| xls, lettura | **0,62** | PhpSpreadsheet 10,26 | 17× più veloce |
| xls, scrittura | **0,93** | PhpSpreadsheet 26,40 | 28× più veloce |
| csv, lettura | **0,31** | `fgetcsv` 0,80 | 2,6× più veloce |
| csv, scrittura | **1,27** | `fputcsv` 1,44 | 1,1× più veloce |

**Memoria**, in MiB: il picco di RSS del processo, al netto di uno script PHP vuoto, su 1.000 righe e su 1.048.576 righe (65.536 per xls, il limite del formato).

| | cellstream, 1.000 righe | cellstream, tutte le righe | Confronto, tutte le righe |
|---|---:|---:|---|
| xlsx, lettura | 2,6 | **6,9** | OpenSpout 3,7 |
| xlsx, scrittura | 3,3 | **6,2** | OpenSpout 1,9 |
| ods, lettura | 2,8 | **2,7** | OpenSpout 1,7 |
| ods, scrittura | 2,8 | **3,1** | OpenSpout 1,8 |
| xls, lettura | 2,4 | **6,4** | PhpSpreadsheet 838 |
| xls, scrittura | 2,6 | **5,5** | PhpSpreadsheet 800 |
| csv, lettura | 1,5 | **1,7** | `fgetcsv` 0,4 |
| csv, scrittura | 2,2 | **2,2** | `fputcsv` 0,4 |

Anche OpenSpout e le funzioni csv di PHP lavorano in streaming, e usano meno memoria. In xlsx e xls, i file con molte stringhe distinte occupano fino a 4 MiB in più per tenerle o deduplicarle, e il resto va in un file temporaneo: è gran parte della differenza fra le due colonne di cellstream.

xlsx e ods si comprimono al livello 5 di zlib; `WriteOptions::compression`, o `compression:` di `Writer::create` in PHP, prende ogni livello da 1, il più veloce, a 9, il file più piccolo.

Valori del 24 dicembre 2026, su una sola macchina (Ubuntu 24.04 in WSL2, PHP 8.3.37), con cellstream 0.2.0, OpenSpout 4.33.0 e PhpSpreadsheet 5.12.0; la memoria delle altre librerie è del 20 dicembre, con le stesse versioni. Il [metodo](docs/spec/v1/11-obiettivi-misurabili.md), il [codice](bench/) e i [risultati grezzi](bench/results/) sono nel repository.

## Installazione

cellstream è alla 0.x: fino alla 1.0 l'API può cambiare fra due minor.

**Rust**, 1.100 o successivo:

```sh
cargo add cellstream
```

**PHP** 8.3, 8.4 e 8.5, NTS e ZTS, con [PIE](https://github.com/php/pie):

```sh
pie install cellstream/cellstream
```

PIE scarica un binario precompilato per Linux x86_64 e aarch64 (glibc e musl), macOS arm64 e Windows x64, e abilita l'estensione. Sugli altri sistemi compila dai sorgenti, e servono Rust 1.100 o successivo ([rustup](https://rustup.rs)), clang e i file di sviluppo di PHP (`phpize`); su Windows non si compila dai sorgenti.

## Rust

```rust
use cellstream::{CellInput, ReadOptions, WriteOptions, create_path, open_path};

fn main() -> cellstream::Result<()> {
    // Lettura: il formato si riconosce dal contenuto, una riga alla volta.
    let mut reader = open_path("input.xlsx", ReadOptions::default())?;
    reader.select_sheet(0)?;
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            println!("riga {} colonna {column}: {:?}", row.index(), cell.value());
        }
    }

    // Scrittura: il formato viene dall'estensione.
    let mut writer = create_path("report.xls", WriteOptions::default())?;
    writer.start_sheet("Report", &[])?;
    writer.add_row(0, [(0, CellInput::new("Totale")), (1, CellInput::new(6.0).with_formula("=SUM(B2:B4)"))], None)?;
    writer.finish()?;
    Ok(())
}
```

Righe e colonne partono da 0. `finish()` è obbligatorio: senza, l'output si scarta.

## PHP

L'estensione PHP si installa con PIE (vedi [Installazione](#installazione)). La sua API è descritta in [§7 della spec](docs/spec/v1/07-api-php.md).

Un `Writer` si usa nel processo che l'ha creato. Dopo `pcntl_fork()`, un figlio che usa il `Writer` del padre riceve un `IoFailure`, a una delle `addRow()` seguenti o a `close()`: nel figlio se ne crea un altro. Il padre continua a scrivere e chiude il suo.

## Fuori perimetro

Modifica di un file esistente, grafici e immagini, tabelle pivot, macro, motore di calcolo, file cifrati (riconosciuti e rifiutati), xlsb, fods, xlsx Strict, Rich Text. L'elenco completo, con il motivo, è nelle issue con l'etichetta [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Limiti noti

I dati che oggi si possono perdere o leggere male, una riga per ogni issue aperta delle milestone [Fase 10](https://github.com/zen-sol/cellstream/milestone/3) e [Fase 11](https://github.com/zen-sol/cellstream/milestone/4) che perde dati, più i limiti per scelta; ogni correzione toglie la sua riga.

### xls

- [#812](https://github.com/zen-sol/cellstream/issues/812): il Writer non scrive `XFExt`, quindi un colore fuori dalla palette a 56 colori, come uno esatto letto da un xls, si approssima con `Approximate` ed è rifiutato con `Strict`.
- [#241](https://github.com/zen-sol/cellstream/issues/241): le funzioni dell'Analysis ToolPak salvate da un Excel non inglese tengono il nome tradotto (`DATA.MESE` per `EDATE`).

### ods

- [#800](https://github.com/zen-sol/cellstream/issues/800): gli Error Value scritti da un LibreOffice localizzato (`#NOME?`) si leggono `Other`.

### Tutti i formati

- [#55](https://github.com/zen-sol/cellstream/issues/55): in Rust, uno `StyleId` di un altro Writer dà in silenzio lo Style sbagliato.

### Per scelta

- [#68](https://github.com/zen-sol/cellstream/issues/68): in xls, oltre i 56 colori, il Writer sceglie il colore più vicino della palette per distanza in RGB, non con una metrica percettiva.
- [#74](https://github.com/zen-sol/cellstream/issues/74): una String vuota si scrive come Cell Empty, quindi si rilegge Empty: Excel la terrebbe come una Cell che sembra vuota ma per cui `ISBLANK` è falso.
- [#105](https://github.com/zen-sol/cellstream/issues/105): in xls, le funzioni dell'Analysis ToolPak (`EDATE`, `NETWORKDAYS`) danno `InvalidValue` in scrittura: un xls ne tiene il nome nella lingua dell'Excel che l'ha salvato, quindi il file andrebbe bene solo per una lingua di Excel. In xlsx si scrivono.
- [#173](https://github.com/zen-sol/cellstream/issues/173): le Formule annidate oltre 64 livelli danno `formula()` None.
- [#174](https://github.com/zen-sol/cellstream/issues/174): le Formule che citano un altro Workbook danno `formula()` None, e se ne legge solo il valore: riscritte, Excel le ricalcolerebbe all'apertura e mostrerebbe `#REF!` al posto del valore quando l'altro file non si raggiunge.
- [#214](https://github.com/zen-sol/cellstream/issues/214): in xlsx, un colore del tema con una tinta positiva può differire da quello di Excel di 1 o 2 per canale.
- [#220](https://github.com/zen-sol/cellstream/issues/220): in xls, i dati fonetici (`ExtRst`) spezzati da un `Continue` si leggono come i format run, senza byte di flag; non verificato in Excel.
- [#289](https://github.com/zen-sol/cellstream/issues/289): in xls, le Formule nel record Formula di BIFF4 (`0x0406`) si ignorano, e le loro Cell si leggono Empty.
- [#306](https://github.com/zen-sol/cellstream/issues/306): nel Date System 1900, i seriali del giorno 0 e del giorno 60 restano Number anche con un'ora e un formato data.
- [#307](https://github.com/zen-sol/cellstream/issues/307): in xlsx, i colori del tema diversi da `srgbClr` e `sysClr` si leggono assenti.
- [#309](https://github.com/zen-sol/cellstream/issues/309): in xls, un `MulRk` o `MulBlank` senza il `colLast` finale perde in silenzio l'ultima voce.
- [#350](https://github.com/zen-sol/cellstream/issues/350), [#353](https://github.com/zen-sol/cellstream/issues/353): in ods, in scrittura con `Approximate` un Number Format senza un data style equivalente perde la lingua o il colore, o diventa `General`; in lettura i data style con trimestre, settimana dell'anno, era o booleano non si traducono: una data diventa `m/d/yyyy`, il resto `General`.
- [#351](https://github.com/zen-sol/cellstream/issues/351): in ods, il segnaposto `?` di un Number Format si scrive come `#`, e `_x` come uno spazio.
- [#352](https://github.com/zen-sol/cellstream/issues/352): in ods, i bordi hair e dash-dot, e gli allineamenti giustificati o distribuiti, si approssimano (`InvalidValue` con `Strict`).
- [#354](https://github.com/zen-sol/cellstream/issues/354): in ods, le funzioni `ORG.OPENOFFICE.*` e `ORG.LIBREOFFICE.*` restano come sono scritte, e danno `InvalidValue` scritte in xls.
- [#356](https://github.com/zen-sol/cellstream/issues/356): in ods, i nomi di Sheet oltre 31 caratteri si scrivono, anche se Excel ne accetta al massimo 31.
- [#387](https://github.com/zen-sol/cellstream/issues/387): in ods, le Formule `msoxl:`, scritte da Excel 2007 SP2, danno `formula()` None.
- [#457](https://github.com/zen-sol/cellstream/issues/457): in ods, il testo di un `<text:list>` in una cella si scarta.
- In ods, Excel apre come `#N/A` una Date o un DateTime prima del 1899-12-31, e mostra il 1899-12-31 come `00/01/1900`, anche se LibreOffice li legge: Excel non ha date prima del 1900.
- [#601](https://github.com/zen-sol/cellstream/issues/601): i nomi degli Sheet si confrontano con la minuscola di ogni carattere, come in Excel salvo lettere rare: due nomi che differiscono solo per la maiuscola di una lettera cherokee, georgiana o fonetica collidono, anche se Excel li accetta entrambi; `Ε` e `ϵ`, e `Ι` e la iota U+1FBE, si accettano insieme, anche se per Excel sono lo stesso nome.
- [#607](https://github.com/zen-sol/cellstream/issues/607): in xlsx e ods, una parte col nome UTF-8 solo nell'extra field Info-ZIP Unicode Path non si trova.

## Documentazione e contributi

La [spec](docs/spec/v1.md), le [decisioni architetturali](docs/adr/), il [glossario](GLOSSARY.md) e le [regole per contribuire](CONTRIBUTING.md) sono in italiano. Codice, doc comment e commit sono in inglese.

## Licenza

A scelta fra [Apache License, Version 2.0](LICENSE-APACHE) e [licenza MIT](LICENSE-MIT).
