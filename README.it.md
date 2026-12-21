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
| xlsx, lettura | **2,58** | OpenSpout 11,79 | 4,6× più veloce |
| xlsx, scrittura | **2,58** | OpenSpout 10,64 | 4,1× più veloce |
| ods, lettura | **4,86** | OpenSpout 5,80 | 1,2× più veloce |
| ods, scrittura | **2,07** | OpenSpout 11,13 | 5,4× più veloce |
| xls, lettura | **0,64** | PhpSpreadsheet 9,63 | 15× più veloce |
| xls, scrittura | **0,91** | PhpSpreadsheet 24,86 | 27× più veloce |
| csv, lettura | **0,31** | `fgetcsv` 0,74 | 2,4× più veloce |
| csv, scrittura | **1,27** | `fputcsv` 1,29 | 1,0× più veloce |

**Memoria**, in MiB: il picco di RSS del processo, al netto di uno script PHP vuoto, su 1.000 righe e su 1.048.576 righe (65.536 per xls, il limite del formato).

| | cellstream, 1.000 righe | cellstream, tutte le righe | Confronto, tutte le righe |
|---|---:|---:|---|
| xlsx, lettura | 2,7 | **6,8** | OpenSpout 3,7 |
| xlsx, scrittura | 3,0 | **5,7** | OpenSpout 1,9 |
| ods, lettura | 2,4 | **2,4** | OpenSpout 1,7 |
| ods, scrittura | 2,7 | **2,7** | OpenSpout 1,8 |
| xls, lettura | 1,9 | **6,0** | PhpSpreadsheet 838 |
| xls, scrittura | 2,3 | **5,3** | PhpSpreadsheet 800 |
| csv, lettura | 1,9 | **1,9** | `fgetcsv` 0,4 |
| csv, scrittura | 1,9 | **2,0** | `fputcsv` 0,4 |

Anche OpenSpout e le funzioni csv di PHP lavorano in streaming, e usano meno memoria. In xlsx e xls, i file con molte stringhe distinte occupano fino a 4 MiB in più per tenerle o deduplicarle, e il resto va in un file temporaneo: è gran parte della differenza fra le due colonne di cellstream.

Valori del 20 dicembre 2026, su una sola macchina (Ubuntu 24.04 in WSL2, PHP 8.3.37), con cellstream prima della 0.1.0, OpenSpout 4.33.0 e PhpSpreadsheet 5.12.0. Il [metodo](docs/spec/v1/11-obiettivi-misurabili.md), il [codice](bench/) e i [risultati grezzi](bench/results/) sono nel repository.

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

## Fuori perimetro

Modifica di un file esistente, grafici e immagini, tabelle pivot, macro, motore di calcolo, file cifrati (riconosciuti e rifiutati), xlsb, fods, xlsx Strict, Rich Text. L'elenco completo, con il motivo, è nelle issue con l'etichetta [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Limiti noti

I dati che oggi si possono perdere o leggere male, una riga per ogni issue aperta della milestone [Fase 10](https://github.com/zen-sol/cellstream/milestone/3); ogni correzione toglie la sua riga.

### csv

- [#583](https://github.com/zen-sol/cellstream/issues/583): il test del round trip può generare una prima Cell che comincia con U+FEFF, che il Writer csv rifiuta a ragione (solo nei test).

### xlsx

- [#74](https://github.com/zen-sol/cellstream/issues/74): una String vuota si scrive come Cell Empty, quindi si rilegge Empty.
- [#214](https://github.com/zen-sol/cellstream/issues/214): un colore del tema con una tinta positiva può differire da quello di Excel di 1 o 2 per canale.
- [#274](https://github.com/zen-sol/cellstream/issues/274): un xlsx cifrato il cui Compound File ha una FAT più lunga del file dà `Corrupt` invece di `Encrypted`.
- [#307](https://github.com/zen-sol/cellstream/issues/307): i colori del tema diversi da `srgbClr` e `sysClr` si leggono assenti.
- [#308](https://github.com/zen-sol/cellstream/issues/308): un `<mergeCells>` prima di `<sheetData>` si ignora senza errore.

### xls

- [#68](https://github.com/zen-sol/cellstream/issues/68): oltre i 56 colori, il Writer sceglie il colore più vicino della palette per distanza in RGB, non con una metrica percettiva.
- [#99](https://github.com/zen-sol/cellstream/issues/99): gli spazi e gli a capo di una Formula si scartano in scrittura.
- [#220](https://github.com/zen-sol/cellstream/issues/220): i dati fonetici (`ExtRst`) spezzati da un `Continue` si leggono come i format run, senza byte di flag; non verificato in Excel.
- [#222](https://github.com/zen-sol/cellstream/issues/222): i colori si leggono dalla palette a 56 colori, non quelli esatti di `XFExt` e del record `Theme`.
- [#233](https://github.com/zen-sol/cellstream/issues/233): gli spazi e gli a capo di una Formula salvata da Excel si scartano in lettura.
- [#241](https://github.com/zen-sol/cellstream/issues/241): le funzioni dell'Analysis ToolPak salvate da un Excel non inglese tengono il nome tradotto (`DATA.MESE` per `EDATE`).
- [#273](https://github.com/zen-sol/cellstream/issues/273): le Cell fuori ordine, scritte da programmi diversi da Excel, danno `Corrupt`.
- [#289](https://github.com/zen-sol/cellstream/issues/289): le Formule nel record Formula di BIFF4 (`0x0406`) si ignorano, e le loro Cell si leggono Empty.
- [#309](https://github.com/zen-sol/cellstream/issues/309): un `MulRk` o `MulBlank` senza il `colLast` finale perde in silenzio l'ultima voce.
- [#659](https://github.com/zen-sol/cellstream/issues/659): un `PtgFuncVar` con un numero di argomenti fuori dal range della funzione si legge così com'è, e riscriverlo fallisce.
- [#709](https://github.com/zen-sol/cellstream/issues/709): la ricerca del `WsBool` di un dialog sheet si ferma anche a `EOF` e a un `BOF` annidato.

### ods

- [#350](https://github.com/zen-sol/cellstream/issues/350): i Number Format senza un data style equivalente (`mmmmm`, `A/P`, le ere, `[DBNum1]`, …) danno `InvalidValue` in scrittura.
- [#351](https://github.com/zen-sol/cellstream/issues/351): il segnaposto `?` di un Number Format si scrive come `#`, e `_x` come uno spazio.
- [#352](https://github.com/zen-sol/cellstream/issues/352): i bordi hair e dash-dot, e gli allineamenti giustificati o distribuiti, si approssimano (`InvalidValue` con `Strict`).
- [#353](https://github.com/zen-sol/cellstream/issues/353): i data style con trimestre, settimana dell'anno, era o booleano si leggono `General`.
- [#354](https://github.com/zen-sol/cellstream/issues/354): le funzioni `ORG.OPENOFFICE.*` e `ORG.LIBREOFFICE.*` restano come sono scritte, e danno `InvalidValue` scritte in xls.
- [#355](https://github.com/zen-sol/cellstream/issues/355): una costante Error Value salvata da Excel (`of:=#N/A`) si rilegge come Formula.
- [#356](https://github.com/zen-sol/cellstream/issues/356): i nomi di Sheet oltre 31 caratteri si scrivono, anche se Excel ne accetta al massimo 31.
- [#366](https://github.com/zen-sol/cellstream/issues/366): un'unione e un'intersezione senza parentesi (`[.A1]~[.B1]![.C1]`) si leggono con la precedenza opposta.
- [#387](https://github.com/zen-sol/cellstream/issues/387): le Formule `msoxl:`, scritte da Excel 2007 SP2, danno `formula()` None.
- [#393](https://github.com/zen-sol/cellstream/issues/393): gli Error Value scritti da un LibreOffice localizzato (`#NOME?`) si leggono `Other`.
- [#405](https://github.com/zen-sol/cellstream/issues/405): un DateTime senza Number Format LibreOffice lo mostra in ordine americano; non verificato in Excel.
- [#416](https://github.com/zen-sol/cellstream/issues/416): LibreOffice legge i bordi `thin` come linee capillari, quindi convertendo in xlsx perde tratteggio, punteggiato e doppio.
- [#433](https://github.com/zen-sol/cellstream/issues/433): Excel legge una Duration negativa come `#VALUE!`.
- [#435](https://github.com/zen-sol/cellstream/issues/435): una Date con un Number Format che non è una data: Excel ignora il formato e lo perde salvando.
- [#457](https://github.com/zen-sol/cellstream/issues/457): il testo di un `<text:list>` in una cella si scarta.
- [#531](https://github.com/zen-sol/cellstream/issues/531): una colonna nascosta si scrive con larghezza `0cm`, che lo schema di ODF non ammette (Excel fa lo stesso).
- [#615](https://github.com/zen-sol/cellstream/issues/615): i booleani di un array costante si scrivono come `TRUE()` e `FALSE()`, che non sono costanti.
- [#768](https://github.com/zen-sol/cellstream/issues/768): un nome fra apici dopo `$$` con uno spazio (`$$'a b'`) si legge come intersezione invece di None.

### Tutti i formati

- [#55](https://github.com/zen-sol/cellstream/issues/55): in Rust, uno `StyleId` di un altro Writer dà in silenzio lo Style sbagliato.
- [#57](https://github.com/zen-sol/cellstream/issues/57): l'output su percorso che sostituisce un file prende i permessi di un file nuovo, non quelli del file sostituito.
- [#173](https://github.com/zen-sol/cellstream/issues/173): le Formule annidate oltre 64 livelli danno `formula()` None.
- [#174](https://github.com/zen-sol/cellstream/issues/174): le Formule che citano un altro Workbook danno `formula()` None.
- [#176](https://github.com/zen-sol/cellstream/issues/176): le Formule matrice (CSE o dinamiche) si leggono come Formule normali, senza tipo né intervallo.
- [#193](https://github.com/zen-sol/cellstream/issues/193): la sottolineatura contabile si legge `Single` o `Double`.
- [#203](https://github.com/zen-sol/cellstream/issues/203): una LAMBDA chiamata subito (`LAMBDA(y,y+1)(1)`) dà `InvalidValue` in scrittura e `formula()` None in lettura.
- [#306](https://github.com/zen-sol/cellstream/issues/306): nel Date System 1900, i seriali del giorno 0 e del giorno 60 restano Number anche con un'ora e un formato data.
- [#529](https://github.com/zen-sol/cellstream/issues/529): un parametro di LET o LAMBDA col nome di una funzione (`=LET(sum,1,SUM(A1))`): vince la funzione; non verificato in Excel.
- [#579](https://github.com/zen-sol/cellstream/issues/579): `xlpm.x` nell'ambito del parametro `x` si rifiuta, e `_xlpm.x` usato senza prefisso si legge `=LET(x,1,x)`; non verificato in Excel.
- [#601](https://github.com/zen-sol/cellstream/issues/601): i nomi degli Sheet si confrontano con le maiuscole di Unicode, quindi `Straße` e `STRASSE` collidono; non verificato in Excel.
- [#607](https://github.com/zen-sol/cellstream/issues/607): in xlsx e ods, una parte col nome UTF-8 solo nell'extra field Info-ZIP Unicode Path non si trova.
- [#631](https://github.com/zen-sol/cellstream/issues/631): in `0;@` e `0;-0;@` la sezione di `@` vale per posizione (negativi, zero); non verificato in Excel.

## Documentazione e contributi

La [spec](docs/spec/v1.md), le [decisioni architetturali](docs/adr/), il [glossario](GLOSSARY.md) e le [regole per contribuire](CONTRIBUTING.md) sono in italiano. Codice, doc comment e commit sono in inglese.

## Licenza

A scelta fra [Apache License, Version 2.0](LICENSE-APACHE) e [licenza MIT](LICENSE-MIT).
